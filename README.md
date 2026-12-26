# MOONSHINE

Vice Sunset rebranded & performance-focused fork of **Vodka Continued 1.1.2 Beta 2** for running GTA VI on Windows (D3D12).

> **Note:** Always download official releases strictly from **[github.com/smitgeorge333/MOONSHINE/releases](https://github.com/smitgeorge333/MOONSHINE/releases)**.

## Features
- **MOONSHINE Vice Sunset UI:** Rebranded launcher, custom geometric M+star icon, staggered launch animation, and rebranded in-game **F9 / F10** overlay.
- **Merged Vodka Continued 1.1.2 Beta 2 Core:**
  - **Darner PR #1180** low-VRAM protection (prevents WDDM from evicting hot per-frame data on 8 GB GPUs).
  - **PGO-optimized build** tuned for 6-core / 12-thread CPUs.
  - **~87 CPU & memory optimizations**, NVIDIA DLSS Frame Generation crash fix (`LARP_PSO_FIRST_BIND_LOCK`), and **97 updated DXIL shader replacements**.
- **MOONSHINE Engineering Additions:**
  - **D3D12 SM 6.6 GPU GI Radiance Cache (`light_cache`)** ported from PengVIn (`LARP_LIGHT_CACHE=0` to disable).
  - **Early BLAS compaction (`640 MiB` margin on `< 10 GiB` GPUs)** to curb ray-tracing VRAM spikes while driving.
  - **`adaptive_shed` enabled by default on `<= 12T` CPUs** to reduce `thin_wait_ms` hitches.
- **Built-in PortWatch Mods Catalog (415+ mods):**
  - Search, sort, category filters, and full mod detail modal with port compatibility, tags, stars/likes, and release links.
  - Visible **`In launcher | In browser`** toggle for opening GitHub & PortWatch links.
  - Native in-launcher download support (saves straight to `Downloads` and opens the folder).
- **GitHub Auto-Updater:** Pulls updates from `smitgeorge333/MOONSHINE` releases while preserving your shader/pipeline cache and saves.

## Installation
### Fresh Install
1. Download **`MOONSHINE-FULL-v1.0.zip`** from [Releases](https://github.com/smitgeorge333/MOONSHINE/releases).
2. Extract it anywhere (do **not** overwrite your game files folder).
3. Run **`moonshine-launcher.exe`** and point it to your game folder.

### Updating from Vodka / Vodka Continued
1. Close the launcher and game.
2. Download **`MOONSHINE-UPDATE.zip`** from [Releases](https://github.com/smitgeorge333/MOONSHINE/releases).
3. Extract into your existing `Vodka` folder with overwrite *(your compiled shader/pipeline cache and saves stay intact)*.
4. Run **`moonshine-launcher.exe`**.

### Integrity Verification
Compare downloaded archives against **`SHA256SUMS.txt`** included in each release.

## Environment Switches
| Variable | Effect |
| --- | --- |
| `LARP_LIGHT_CACHE=0` | Disables the D3D12 SM 6.6 GPU GI Radiance Cache |
| `LARP_THIN_ADAPTIVE_SHED=0` | Disables default-on adaptive thread shedding on `<= 12T` CPUs |
| `LARP_SUBMIT_AHEAD=1` | Opt-in dedicated queue submission thread (off by default) |

## Building from Source
1. Install Rust (MSVC toolchain), Node.js, and Windows SDK (DXC 1.9).
2. Run `powershell -ExecutionPolicy Bypass -File scripts/fetch-ffx.ps1` once.
3. Build the core: `cargo build --release --bin vodka`
4. Build the launcher: `cd launcher && npm install && npm run build && npx tauri build --no-bundle`

## Credits & License
Licensed under **GPL-3.0** (see [`LICENSE`](LICENSE)).

- Based on the original **VODKA** project.
- Built on **Vodka Continued** (`ClemEsBot1`) `1.1.2 Beta 2`.
- Incorporates ideas/ports from **PengVIn** (`light_cache`) and **Darner** (PR #1180).
