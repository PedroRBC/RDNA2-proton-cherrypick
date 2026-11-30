# RDNA2-proton-cherrypick

[VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) made to run on an
RDNA 2 card (RX 6000) under Proton, with fixes and features gathered from the
other VIctory forks. Every change is a small commit with its origin named in
the message, and the original author kept.

No game files in here. Bring your own dump.

## What is different from VIctory-xmem

- **It runs on RDNA 2.** Stock xmem does not get into the game on an
  RX 6700 XT. Two fixes are needed, and they are also offered upstream in
  [lobomfz/VIctory-xmem#17](https://github.com/lobomfz/VIctory-xmem/pull/17):
  - `victory warm` no longer waits forever for pipelines the driver refuses.
  - A stand-in descriptor is made again instead of copied out of the
    shader-visible heap. RDNA 2's 64-byte descriptors made that copy fail.
    This is the fix worked out with zocram4cc in
    [Coasting PR #1](https://codeberg.org/erry/coasting/pulls/1).
- **Three upstream defaults are off here,** because on the RX 6700 XT they
  cost frames or crashed:
  - `VICTORY_LOW_MEMORY` cost about 5 fps (20.4 → 15.8).
  - `VICTORY_NULL_BUFFER_ZEROS` and `VICTORY_NULL_ROOTS` lost the device in
    8 of 9 runs, against none in 5 with them off.
  - Set any of them to `1` to turn it back on.
- **About 100 fixes ported** from Coasting, Vertex, legendary, BigCheese,
  VIctory-NVIDIA, dfm, kcdev and klbf-lab. They cover fences, descriptor
  records, slot reuse, copies and readbacks, physical pages, tiles, texture
  sweeps, pipeline workers and HLE calls.
- **New features, all optional:**
  - FSR 3 frame generation in the runtime
  - the F1 settings menu
  - any output size and aspect ratio
  - native keyboard and mouse with the in-game F4 Controls menu
  - frame pacing, a per-frame CSV and a debug HUD

## How it runs here

| | |
|---|---|
| CPU / GPU / RAM | Ryzen 5 5600, RX 6700 XT 12 GB, 31 GB |
| System | CachyOS, kernel 7.3 |
| Runtime | Proton-CachyOS 11.0 (slr), Mesa 26.3.1 with xmem's RADV patch |
| Output | 1920×1080, headless gamescope |

Each run is measured from 20 to 55 s after the world loads. The figures are
the mean of two runs. The same build moves 1–2 fps from run to run with the
scene: the draws per frame range from 6.3k to 8.8k, and each 1k costs about
2 ms.

| Build | Series X, game's scale | Series X, scale 1.0 | Series S, 720p → 1080p (game's FSR) |
|---|---|---|---|
| VIctory-xmem `109cdb5`, stock | does not reach the game | — | — |
| RDNA 2 fixes only (`rdna2-fixes`) | 20.5 | not measured | not measured |
| This fork, `LOW_MEMORY` still on | 15.8 | not measured | not measured |
| **This fork, ray tracing on** (run.sh default) | **21.1** | **17.6** | **20.2** |
| **This fork, ray tracing off** (`VICTORY_BVH_BUILDER=0`) | **22.4** (one run) | not measured | **20.9** |
| Coasting, local build, for comparison (ray tracing off) | not measured | 18.6 | 22.9 (four runs) |

The figures come from 2026-11-30, except the `rdna2-fixes` and `LOW_MEMORY`
rows, which come from earlier runs. No run lost the device, and the GPU was
the limit in every one, at 92–98 % busy. On a 12 GB card, keep other GPU
programs closed.

**Still behind Coasting on Series S.** At the same load (7.6k draws a frame),
Coasting reaches 22.3 fps, this fork 21.2 with ray tracing off and 19.9 with
it on. Two things make up the difference, and both are pending work:

1. xmem's `run.sh` turns ray tracing on by default, which costs about
   1.3 fps on Series S. Coasting leaves it off.
2. Coasting turns on `VICTORY_CP_SHARE_ROOTS` and `VICTORY_CP_JOIN_SUBMITS`
   (about 0.6 fps) and runs vkd3d with device generated commands (about
   0.4 fps). These come from Coasting's GPU-command work, which is not
   ported yet because xmem rewrote that code.

## Run

```sh
./setup.sh
echo 'GAME=/path/to/your/dump' > run.conf
./run.sh shaders
./run.sh play
```

`setup.sh` fetches and builds Mesa, vkd3d-proton, a wineserver for your Wine,
the Windows SDK and VIctory itself, and names any tool it misses. `env.sh`
picks Proton-CachyOS, GE-Proton or Proton Experimental if one is installed.
Set `PROTON=/path` in `run.conf` to choose one yourself, or
`USE_SYSTEM_WINE=1` to use the system Wine.

The first `play` prepares every pipeline from your dump before the game opens.
It takes several minutes and about 6 GiB of cache, and resumes if you
interrupt it. Saves, caches, logs and your keys stay in `local/`.

### Launcher options

Put these after the mode or in `run.conf`. The ones marked *env* are read
before `run.conf`, so they go in front of the command:
`FFX_FG=1 ./run.sh play`.

| Option | Effect |
|---|---|
| `NATIVE=1` | 1920×1080 output, render scale 1.0 (what the table above uses) |
| `CONSOLE=series-s` | Series S profile |
| `VICTORY_OUTPUT=2560x1440` | Render size |
| `VICTORY_FULLSCREEN=1` | Borderless full screen |
| `VICTORY_BVH_BUILDER=0` | No ray tracing: about +0.7 to +1.3 fps, most on Series S |
| `KBM=0` | The stand-in pad instead of native keyboard and mouse |
| `INPUT=legendary` / `INPUT=coasting` | Earlier input modes, kept for comparison |
| `LEAVE_OUT=1` / `all` | Skip decal defrag and heat haze (`all`: water lighting too); about +1.5 fps |
| `FFX_FG=1` *(env)* | FSR 3 frame generation in the runtime; DLLs in `deps/ffx` or `FFX_DIR` |
| `FG=1` *(env)* | Lets the lsfg-vk layer run (it needs its own profile for `victory.exe`) |
| `EARLY_EXTRA=1` *(env)* | Also start BigCheese's early pipeline list at creation |
| `MUTE=1` | No sound |
| `KEEP_FREE=<MiB>` | RAM kept free for the system (default 8192) |

### In the game

| Key | What |
|---|---|
| F1 | Settings menu: aspect ratio, HUD size. Saved in `local/victory-settings.txt` |
| F4 | Controls menu: rebind keys. Saved in `local/native-keys.txt` |
| F7 | Pause FSR 3 frame generation (with `FFX_FG=1`) |
| Click / Left Alt | Take the mouse / give it back |

### Runtime switches added here

They are all off unless noted. Put them in `run.conf` or after the mode.

| Switch | Effect |
|---|---|
| `VICTORY_FPS=<n>` | Pace light frames to *n* fps |
| `VICTORY_OUTPUT_SIZE`, `VICTORY_ASPECT`, `VICTORY_HUD_LINES` | Any output size and aspect on Series X |
| `VICTORY_LOD_BIAS=<levels>` | Extra texture LOD bias for upscaled output |
| `VICTORY_FIDELITYFX_HOST=1` | The PC upscaler serves the title's own FidelityFX profile |
| `VICTORY_SKIP_MOVIES=open\|end\|fast` | Skip the Bink movies |
| `VICTORY_MOUSE_SENSITIVITY=<x>` | Mouse speed |
| `VICTORY_FRAMETIME_DUMP=<file>` | CSV row per frame-rate summary |
| `VICTORY_DEBUG_HUD=1` | Desktop HUD with the frame figures |
| `VICTORY_DSTORAGE_CACHE_MB=<MB>` | Keep decoded DirectStorage results |
| `VICTORY_WIDE_COPY=1`, `VICTORY_WIDE_WORKERS=<n>`, `VICTORY_WIDE_CHUNK=<n>` | How large copies and refreshes spread over threads |
| `VICTORY_SEND_SPARE_MB=<n>` | Spare send-buffer room |
| `VICTORY_SHRINK_KEPT=1` | Give back room only a burst needed |
| `VICTORY_HOST_EARLY=1` | Make the host GPU before the title starts |
| `VICTORY_HOIST_LOADS=1` | Hoist loop-invariant loads in shaders that write no memory |
| `VICTORY_BIND_FILTER=1` | Skip root arguments the host list already holds |
| `VICTORY_RT_MISS=1`, `VICTORY_BVH_MISS=1`, `VICTORY_BVH_NO_HIT=1` | Cheaper ray tracing paths, for testing |
| `VICTORY_SCC_EXACT=1`, `VICTORY_D16_BITS=1`, `VICTORY_E5_ALPHA_ONE=1` | Shader accuracy fixes, for testing |
| `VICTORY_STAND_IN_REMAKE=0\|1` | Force the RDNA 2 stand-in fix off or on (auto: on with 64-byte descriptors) |
| `VICTORY_LAUNCH_GUARD=0` | Send zero-group launches to the driver (guard on by default) |
| `VICTORY_PIPELINE_WATCH=0` | Do not replace pipeline workers that end (watch on by default under Wine) |
| `VICTORY_TITLE_WATCHDOG=1` | Keep the title's own hang handler (it stores to address 0) |
| `VICTORY_MENU=0` | Leave the F1 menu out |

Starting `victory.exe` without the script? Put switches in the `[env]` table
of `victory.toml` (see `victory.example.toml`).

## Patches

`patches/` holds what changes in Mesa, vkd3d-proton and Wine. Edit under
`deps/<name>`, rebuild with `./setup.sh <name>`, save with
`tools/patch.sh <name>`.

## Credits

Base: [VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) by lobomfz, on
[VIctory](https://github.com/Marvisak/VIctory) by Marvisak and contributors.

Commits here keep their authors: PedroRBC, zocram4cc, EatCodeSleep2, avt0m4t
and AscilCH. The work ported from other forks is credited in each commit
message, with the commit it came from:

- [Coasting](https://codeberg.org/erry/coasting): erry and zocram4cc.
  Descriptor records, the stand-in fix, frame pacing, the FidelityFX host
  profile and the original input.
- [Vertex](https://github.com/proneonn/Vertex) by proneonn: native keyboard
  and mouse, the F4 Controls menu, and many GPU fixes (several carried from
  AnyXboxX pull requests).
- [legendary](https://github.com/maakiopus/Legendary) by maakiopus: the F1 menu,
  output size, the debug HUD and frametime CSV, movie skip, audio DSP, the
  pipeline worker watch, and options from Beqren, edsuuu and foxhound.
- [Dolores](https://git.gtahub.st/Trex/Dolores) by Trex: the settings menu and
  aspect ratio work legendary took.
- [VIctory-BigCheese](https://github.com/computermakemegta6/VIctory-BigCheese):
  FSR 3 frame generation, the early pipeline list, pipeline worker fixes.
- [VIctory-NVIDIA](https://github.com/asdaasdsaddf/VIctory-NVIDIA) (vnv):
  texture, barrier, draw and shadow fixes.
- [dfm](https://github.com/dfmbrollins/victory-linux-nvidia): fence, HLE,
  physical page and memcmp fixes.
- [kcdev1/victory-linux-native](https://github.com/kcdev1/victory-linux-native):
  the launch guard and exact SCC.
- [klbf-lab](https://github.com/PastiiJay/klbf-lab) by PastiiJay: loop
  hoisting, the bind filter, the DirectStorage cache (from kroeeee-eeee).
- [hle-d3d12-amd](https://github.com/LibsMQG/hle-d3d12-amd) (libs),
  [HotScarlett](https://git.ctag-cf.com/hotdaduska/hotscarlett) and jobby's
  Steam Deck harness, for smaller pieces.
- Fixes those forks carried from
  [avatarmanz](https://github.com/avatarmanz/VIctory-7900XTX),
  [fxceless](https://github.com/fxceless/victory-fork),
  [DexNom](https://github.com/DexNom/VIctory) and Pierrot1398.

And everyone VIctory-xmem credits:
[avatarmanz](https://github.com/avatarmanz/VIctory-7900XTX),
[fxceless](https://github.com/fxceless/victory-fork),
[DexNom](https://github.com/DexNom/VIctory),
[Belobug](https://github.com/Belobug/VIctory-Belobug-AMD),
[FQY55kai](https://github.com/FQY55kai/ZJOU-VICTORY),
[myokex](https://github.com/myokex/victory-amd),
[triippywhale](https://github.com/triippywhale/VIctory-7900XTX),
[trustno1-coder](https://github.com/trustno1-coder/VIctory-NVIDIA),
[PastiiJay](https://github.com/PastiiJay/klbf-lab), Geckomacabre and
cxy0072019-sketch.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
