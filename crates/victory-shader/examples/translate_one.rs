//! Translate extracted console shader containers on Linux with the records path enabled.
//! Set VICTORY_EMIT_DUMP to an existing directory outside the repository for
//! DXIL containers (`dxc -dumpbin` input) and the console ISA listing.

use std::io::{BufWriter, Write};
use std::path::Path;
use victory_shader::{
    Container, FourCC, HwStage, emit, gfx10, io, native_programs, resource, spill, structure,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1).peekable();
    let wave = if args.peek().is_some_and(|arg| arg == "--wave") {
        args.next();
        match args.next().as_deref() {
            Some("32") => 32,
            Some("64") => 64,
            _ => return Err("--wave takes 32 or 64".into()),
        }
    } else {
        64
    };
    if args.peek().is_none() {
        return Err("usage: translate_one [--wave 32|64] FILE...".into());
    }
    emit::set_host_max_wave(wave);
    emit::set_host_rdna(true);
    let null_slot = (1 << 21) - 1;
    emit::set_view_heap_limit(null_slot);
    if std::env::var_os("VICTORY_RECORDS").is_none_or(|v| v != "0") {
        emit::set_records(null_slot - 2 * emit::RECORDS_CHUNKS - 1);
        if std::env::var_os("VICTORY_REC_TWINS").is_none_or(|v| v != "0") {
            emit::set_record_twins(emit::RECORD_TWINS);
        }
    }
    let dump = std::env::var_os("VICTORY_EMIT_DUMP")
        .map(std::fs::canonicalize)
        .transpose()?;
    if let Some(dir) = &dump {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()?;
        if dir.starts_with(repo)
            || dir
                .ancestors()
                .any(|p| p.join(".git").exists() || p.join(".victory-root").exists())
        {
            return Err("put the shader dumps outside Git checkouts".into());
        }
    }
    let mut failed = false;
    for path in args {
        if let Err(err) = translate(Path::new(&path), dump.as_deref()) {
            eprintln!("{path}: {err}");
            failed = true;
        }
    }
    if failed {
        return Err("one or more shaders failed to translate".into());
    }
    Ok(())
}

fn translate(path: &Path, dump: Option<&Path>) -> Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read(path)?;
    let container = Container::parse(&bytes)?;
    let part = container
        .part(FourCC::DXIL)
        .or(container.part(FourCC::ACCC))
        .ok_or("no DXIL part")?;
    let mut found = false;
    for native in native_programs(part.data)? {
        if !matches!(
            native.stage,
            HwStage::Vs | HwStage::Ps | HwStage::Cs | HwStage::Ms
        ) {
            continue;
        }
        found = true;
        let isa = gfx10::decode(&native.patched_code())?;
        let program = spill::build(&native)?;
        let structured = structure::structure(&program)?;
        let resources = resource::track(&program, &native.layout, native.stage, Some(&structured))?;
        let io = io::raise(&program, &native)?;
        let host =
            emit::emit_with_retries(&container, &native, &program, &structured, &io, &resources)?;
        let resource_sites = resources
            .descriptors
            .iter()
            .filter(|d| d.role == resource::Role::Resource)
            .count();
        println!(
            "{} {:?}: {} ISA instructions, wave{}, {} resource sites, waterfall sites: {} compares / {} first-lane reads / {} descriptor loads, {} DXIL bytes",
            path.display(),
            native.stage,
            isa.len(),
            if native.wave64 { 64 } else { 32 },
            resource_sites,
            resources.waterfall.compares.len(),
            resources.waterfall.reads.len(),
            resources.waterfall.loads.len(),
            host.dxil.len(),
        );
        if let Some(census) = emit::census::take(&host.dxil) {
            print!("  census {}", path.display());
            for (kind, count) in emit::census::KINDS.iter().zip(census.counts) {
                print!(" {kind}={count}");
            }
            println!();
        }
        if let Some(dir) = dump {
            let name = path
                .file_stem()
                .ok_or("missing input file name")?
                .to_string_lossy();
            let stem = format!("{name}.{:?}", native.stage);
            let mut listing =
                BufWriter::new(std::fs::File::create(dir.join(format!("{stem}.isa")))?);
            for inst in &isa {
                writeln!(listing, "{:06x}  {}", inst.offset, inst.text(native.wave64))?;
            }
            listing.flush()?;
            std::fs::write(dir.join(format!("{stem}.dxil")), &host.dxil)?;
        }
    }
    if !found {
        return Err("no vertex, pixel, compute or mesh program".into());
    }
    Ok(())
}
