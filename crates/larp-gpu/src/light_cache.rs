//! GPU GI Radiance Cache for D3D12 (ported from PengVIn `light_cache.rs`, GPL-3.0-or-later).
//!
//! Intercepts the title's ray-traced GI pipeline (`Step::Traced` -> `Step::Sorted` -> `Step::Shaded`):
//! - At `Step::Sorted`, runs `lookup.dxil` (SM 6.6) over the spatial hash cache (`slots`, `cells`,
//!   `pasts`, `regions`). On a trusted cache hit, writes cached radiance directly into the title's
//!   radiance buffer, sets `materials[ray] = 0xFFFF`, and decrements `bins[material]` so the heavy
//!   `Step::Shaded` pass skips shading those rays completely.
//! - On a cache miss, enqueues hits into `queue` and updates indirect dispatch counts.
//! - At `Step::Shaded`, runs `learn.dxil` (indirect) -> `settle.dxil` (indirect) -> `regions.dxil`
//!   to update the spatial hash cells, detect lighting/sun/exposure cuts, and sweep expired entries.
//!
//! Default ON when ray tracing is active; `LARP_LIGHT_CACHE=0` disables.
//! `Cache: NONE` (does not alter any title shaders or `PIPELINE_CODE`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::descriptor::View;
use crate::host::HostList;

const LOOKUP_DXIL: &[u8] = include_bytes!("light_cache/lookup.dxil");
const LEARN_DXIL: &[u8] = include_bytes!("light_cache/learn.dxil");
const SETTLE_DXIL: &[u8] = include_bytes!("light_cache/settle.dxil");
const REGIONS_DXIL: &[u8] = include_bytes!("light_cache/regions.dxil");

const REGIONS: u32 = 1 << 14;
const QUEUE_LEN: u32 = 1 << 18;
const RAYS_PER_PROBE: u32 = 128;
const REST: Duration = Duration::from_secs(1);

const DESCRIPTOR_SLOTS: u32 = 64;
const DESCRIPTORS_PER_SLOT: u32 = 21; // 8 SRVs (t0..t7) + 13 UAVs (u0..u12)

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Step {
    Traced { binned: bool },
    Reflected { binned: bool },
    Sorted,
    Shaded,
}

/// FNV-1a 32-bit hash matching PengVIn `pengvin_shader::spirv::program_id`.
pub(crate) fn program_id(code: &[u8]) -> u32 {
    code.iter().fold(0x811c_9dc5u32, |h, &b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

fn canonical_id(id: u32) -> u32 {
    match id {
        0xf3b0_6f07 => 0x49fe_ac3c,
        0xdaf4_09b2 => 0x7092_fb0d,
        0x7cc0_61a5 => 0x07a7_2baf,
        0x5010_bca6 => 0x6214_2fc4,
        _ => id,
    }
}

static SORTED_HASH: OnceLock<String> = OnceLock::new();
static SHADED_HASH: OnceLock<String> = OnceLock::new();

pub(crate) fn step_of_hash(hash: &str) -> Option<Step> {
    match hash {
        // ScreenProbes_TraceRays (RayBinning + ShaderBinning)
        "306e8053bb5c7b83" | "3adb6fc86da11a5b" | "9ac4b1d124bf5473" | "f22a76fcb967ee59" => {
            Some(Step::Traced { binned: true })
        }
        // ScreenProbes_TraceRays (ShaderBinning only, unbinned)
        "0f9382de73901605" | "ca91c1392fd098a4" | "d5f6125b52723fc9" | "f76abe011ea678b3" => {
            Some(Step::Traced { binned: false })
        }
        // RaytraceVBuffer (Rough reflections — Phase 2 hook)
        "08e50a381bf0a55d" | "41d9434155880e8a" | "6d7fe7745ab9c6d8" | "8e5d070d8d4793ea" => {
            Some(Step::Reflected { binned: true })
        }
        "0fa0a1fcb90a8d21" | "381ef16494cc782d" => Some(Step::Reflected { binned: false }),
        // Hardcoded from live airport run (v1.5 launcher.log)
        "8dd8d739047fe557" => Some(Step::Sorted),
        "b48d48f8304e5bd3" => Some(Step::Shaded),
        _ => {
            if let Some(s) = SORTED_HASH.get()
                && s == hash
            {
                return Some(Step::Sorted);
            }
            if let Some(s) = SHADED_HASH.get()
                && s == hash
            {
                return Some(Step::Shaded);
            }
            None
        }
    }
}

pub(crate) fn step_of_id(id: u32) -> Option<Step> {
    match canonical_id(id) {
        0x49fe_ac3c | 0x7092_fb0d | 0x6214_2fc4 | 0x07a7_2baf => Some(Step::Traced { binned: true }),
        0x0fd6_e973 | 0xebd6_852d | 0xec00_f895 | 0x106b_e9ce => Some(Step::Traced { binned: false }),
        0xf00b_97d0 => Some(Step::Sorted),
        0xea66_71fd => Some(Step::Shaded),
        _ => None,
    }
}

pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let rt_off = std::env::var("LARP_RT").is_ok_and(|v| v.trim().eq_ignore_ascii_case("off"));
        let on = !rt_off && !larp_core::switch::is_off(std::env::var("LARP_LIGHT_CACHE").ok().as_deref());
        tracing::info!(on, "light_cache: GPU GI radiance cache (LARP_LIGHT_CACHE)");
        on
    })
}

static PSO_STEPS: OnceLock<RwLock<HashMap<usize, Step>>> = OnceLock::new();
static ANY_PSO: AtomicBool = AtomicBool::new(false);

fn pso_map() -> &'static RwLock<HashMap<usize, Step>> {
    PSO_STEPS.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Called from `device.rs` when the title creates a compute pipeline.
/// Extracts the native GFX10 compute ISA from the Xbox DXBC container (`DXIL` ->
/// `XDAT` -> `XBCH` -> `FSSM` -> `HwStage::Cs`) and hashes it with FNV-1a 32-bit
/// to match PengVIn's `program_id`.
#[allow(dead_code)]
pub(crate) fn register_compute_pso(pso: usize, bytecode: &[u8]) {
    if pso == 0 || bytecode.is_empty() || !enabled() {
        return;
    }
    let mut matched = None;
    if let Ok(container) = larp_shader::dxbc::Container::parse(bytecode)
        && let Some(dxil) = container.part(larp_shader::dxbc::FourCC::DXIL)
        && let Ok(programs) = larp_shader::native::native_programs(dxil.data)
    {
        for prog in &programs {
            if prog.stage == larp_shader::native::HwStage::Cs {
                let id = program_id(&prog.code);
                if let Some(step) = step_of_id(id) {
                    matched = Some((id, step));
                    break;
                }
            }
        }
    } else {
        let id = program_id(bytecode);
        if let Some(step) = step_of_id(id) {
            matched = Some((id, step));
        }
    }
    if let Some((id, step)) = matched {
        if let Ok(mut map) = pso_map().write() {
            map.insert(pso, step);
            ANY_PSO.store(true, Relaxed);
        }
        tracing::info!(id = format_args!("{id:#010x}"), ?step, "light_cache: hooked title GI compute PSO");
    }
}

#[allow(dead_code)]
#[inline]
pub(crate) fn step_for_pso(pso: usize) -> Option<Step> {
    if pso == 0 || !ANY_PSO.load(Relaxed) {
        return None;
    }
    pso_map().read().ok()?.get(&pso).copied()
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct FrameParams {
    now: u32,
    rays: u32,
    bin_count: u32,
    slot_mask: u32,
    region_mask: u32,
    queue_length: u32,
    touched_length: u32,
    object_count: u32,
    has_radiance: u32,
    probes_off: u32,
    requests_off: u32,
    radiance_off: u32,
    distances_off: u32,
    materials_off: u32,
    hits_off: u32,
    bins_off: u32,
    view_off: u32,
    world_off: u32,
    exposure_off: u32,
    sun_off: u32,
    objects_off: u32,
    pad0: u32,
}

const _: () = assert!(size_of::<FrameParams>() == 22 * 4);

#[derive(Clone)]
struct BufRef {
    resource: ID3D12Resource,
    guest_addr: u64,
    offset: u32,
    bytes: u32,
}

#[derive(Clone)]
struct TracedBindings {
    probes: BufRef,
    requests: BufRef,
    distances: BufRef,
    materials: BufRef,
    hits: BufRef,
    bins: BufRef,
    view: BufRef,
    world: BufRef,
    exposure: BufRef,
    sun: BufRef,
    rays: u32,
    bin_count: u32,
}

struct PendingState {
    traced: Option<TracedBindings>,
    active: Option<(TracedBindings, u32)>, // (bindings, frame_now)
    last_radiance: Option<BufRef>,
    last_objects: Option<(BufRef, u32)>,
}

static PENDING: Mutex<PendingState> = Mutex::new(PendingState {
    traced: None,
    active: None,
    last_radiance: None,
    last_objects: None,
});

struct GpuCache {
    device: ID3D12Device,
    root: ID3D12RootSignature,
    pso_lookup: ID3D12PipelineState,
    pso_learn: ID3D12PipelineState,
    pso_settle: ID3D12PipelineState,
    pso_regions: ID3D12PipelineState,
    dispatch_sig: ID3D12CommandSignature,
    heap: ID3D12DescriptorHeap,
    heap_inc: u32,
    ring_cursor: AtomicU32,
    slots_count: u32,
    slots: ID3D12Resource,
    cells: ID3D12Resource,
    pasts: ID3D12Resource,
    sides: ID3D12Resource,
    sums: ID3D12Resource,
    regions: ID3D12Resource,
    queue: ID3D12Resource,
    touched: ID3D12Resource,
    counters: ID3D12Resource,
    counters_init: ID3D12Resource,
    dummy_buf: ID3D12Resource,
    now: AtomicU32,
    last_used: Mutex<Instant>,
}

// SAFETY: D3D12 device/root/PSO/resources/heaps are free-threaded COM interfaces.
unsafe impl Send for GpuCache {}
unsafe impl Sync for GpuCache {}

fn make_uav_buffer(device: &ID3D12Device, bytes: u64) -> Option<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes.max(256),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ..Default::default()
    };
    let mut out: Option<ID3D12Resource> = None;
    // SAFETY: plain committed default buffer creation.
    unsafe {
        device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut out)
            .ok()?;
    }
    out
}

fn make_upload_counters(device: &ID3D12Device) -> Option<ID3D12Resource> {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_UPLOAD, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: 256,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_NONE,
        ..Default::default()
    };
    let mut out: Option<ID3D12Resource> = None;
    let init: [u32; 10] = [0, 1, 1, 0, 0, 1, 1, 0, 0, 0];
    // SAFETY: plain upload buffer creation + initial 40-byte fill.
    unsafe {
        device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_GENERIC_READ, None, &mut out)
            .ok()?;
        let res = out?;
        let mut ptr = std::ptr::null_mut();
        res.Map(0, None, Some(&mut ptr)).ok()?;
        std::ptr::copy_nonoverlapping(init.as_ptr().cast::<u8>(), ptr.cast::<u8>(), size_of_val(&init));
        res.Unmap(0, None);
        Some(res)
    }
}

fn create_root_sig(device: &ID3D12Device) -> Option<ID3D12RootSignature> {
    let ranges = [
        D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 8,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        },
        D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_UAV,
            NumDescriptors: 13,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 8,
        },
    ];
    let params = [
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: 22 },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                    NumDescriptorRanges: ranges.len() as u32,
                    pDescriptorRanges: ranges.as_ptr(),
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ];
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        NumStaticSamplers: 0,
        pStaticSamplers: std::ptr::null(),
        Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
    };
    let mut blob = None;
    let mut err = None;
    // SAFETY: valid descriptors above live through D3D12SerializeRootSignature.
    unsafe {
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1_0, &mut blob, Some(&mut err)).ok()?;
        let blob = blob?;
        let slice = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device.CreateRootSignature(0, slice).ok()
    }
}

fn create_pso(device: &ID3D12Device, root: &ID3D12RootSignature, dxil: &[u8]) -> Option<ID3D12PipelineState> {
    let mut desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
        pRootSignature: std::mem::ManuallyDrop::new(Some(root.clone())),
        CS: D3D12_SHADER_BYTECODE { pShaderBytecode: dxil.as_ptr().cast(), BytecodeLength: dxil.len() },
        ..Default::default()
    };
    // SAFETY: root signature and static DXIL bytecode are valid.
    let res = unsafe { device.CreateComputePipelineState(&desc) };
    unsafe { std::mem::ManuallyDrop::drop(&mut desc.pRootSignature) };
    res.ok()
}

fn create_dispatch_sig(device: &ID3D12Device) -> Option<ID3D12CommandSignature> {
    let arg = D3D12_INDIRECT_ARGUMENT_DESC {
        Type: D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH,
        ..Default::default()
    };
    let desc = D3D12_COMMAND_SIGNATURE_DESC {
        ByteStride: 12,
        NumArgumentDescs: 1,
        pArgumentDescs: &arg,
        NodeMask: 0,
    };
    let mut out: Option<ID3D12CommandSignature> = None;
    // SAFETY: plain Dispatch indirect command signature (no root signature needed).
    unsafe { device.CreateCommandSignature(&desc, None, &mut out).ok()? };
    out
}

fn slot_count_for_budget(tight: bool) -> u32 {
    if tight { 1 << 18 } else { 1 << 19 }
}

impl GpuCache {
    fn new() -> Option<Self> {
        let host = crate::host::host()?;
        let device: ID3D12Device = host.device.clone().into();
        let root = create_root_sig(&device)?;
        let pso_lookup = create_pso(&device, &root, LOOKUP_DXIL)?;
        let pso_learn = create_pso(&device, &root, LEARN_DXIL)?;
        let pso_settle = create_pso(&device, &root, SETTLE_DXIL)?;
        let pso_regions = create_pso(&device, &root, REGIONS_DXIL)?;
        let dispatch_sig = create_dispatch_sig(&device)?;

        let heap_desc = D3D12_DESCRIPTOR_HEAP_DESC {
            Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            NumDescriptors: DESCRIPTOR_SLOTS * DESCRIPTORS_PER_SLOT,
            Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            NodeMask: 0,
        };
        // SAFETY: plain shader-visible descriptor heap creation.
        let heap: ID3D12DescriptorHeap = unsafe { device.CreateDescriptorHeap(&heap_desc).ok()? };
        let heap_inc = unsafe { device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV) };

        let slots_count = slot_count_for_budget(crate::cardmem::tight_budget());
        let s = u64::from(slots_count);
        let slots = make_uav_buffer(&device, s * 8)?;
        let cells = make_uav_buffer(&device, s * 16)?;
        let pasts = make_uav_buffer(&device, s * 16)?;
        let sides = make_uav_buffer(&device, s * 4)?;
        let sums = make_uav_buffer(&device, s * 16)?;
        let regions = make_uav_buffer(&device, u64::from(REGIONS + 1) * 32)?;
        let queue = make_uav_buffer(&device, u64::from(QUEUE_LEN) * 32)?;
        let touched = make_uav_buffer(&device, s * 4)?;
        let counters = make_uav_buffer(&device, 64)?;
        let counters_init = make_upload_counters(&device)?;
        let dummy_buf = make_uav_buffer(&device, 256)?;

        tracing::info!(
            slots = slots_count,
            vram_mb = (s * 64 + u64::from(REGIONS + 1) * 32 + u64::from(QUEUE_LEN) * 32) >> 20,
            "light_cache: D3D12 SM 6.6 GI radiance cache initialized"
        );
        Some(Self {
            device,
            root,
            pso_lookup,
            pso_learn,
            pso_settle,
            pso_regions,
            dispatch_sig,
            heap,
            heap_inc,
            ring_cursor: AtomicU32::new(0),
            slots_count,
            slots,
            cells,
            pasts,
            sides,
            sums,
            regions,
            queue,
            touched,
            counters,
            counters_init,
            dummy_buf,
            now: AtomicU32::new(0),
            last_used: Mutex::new(Instant::now()),
        })
    }

    fn get() -> Option<&'static Self> {
        static CACHE: OnceLock<Option<GpuCache>> = OnceLock::new();
        CACHE.get_or_init(Self::new).as_ref()
    }

    fn write_raw_srv(&self, cpu: D3D12_CPU_DESCRIPTOR_HANDLE, res: &ID3D12Resource) {
        let width = unsafe { res.GetDesc().Width };
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV {
                    FirstElement: 0,
                    NumElements: ((width / 4).min(u64::from(u32::MAX))) as u32,
                    StructureByteStride: 0,
                    Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                },
            },
        };
        unsafe { self.device.CreateShaderResourceView(res, Some(&desc), cpu) };
    }

    fn write_raw_uav(&self, cpu: D3D12_CPU_DESCRIPTOR_HANDLE, res: &ID3D12Resource) {
        let width = unsafe { res.GetDesc().Width };
        let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_UAV {
                    FirstElement: 0,
                    NumElements: ((width / 4).min(u64::from(u32::MAX))) as u32,
                    StructureByteStride: 0,
                    CounterOffsetInBytes: 0,
                    Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                },
            },
        };
        unsafe { self.device.CreateUnorderedAccessView(res, None, Some(&desc), cpu) };
    }

    fn bind_table(
        &self,
        list: &HostList,
        traced: &TracedBindings,
        radiance: Option<&BufRef>,
        objects: Option<&BufRef>,
    ) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        let slot = self.ring_cursor.fetch_add(1, Relaxed) % DESCRIPTOR_SLOTS;
        let base_idx = slot * DESCRIPTORS_PER_SLOT;
        let cpu0 = unsafe { self.heap.GetCPUDescriptorHandleForHeapStart() };
        let gpu0 = unsafe { self.heap.GetGPUDescriptorHandleForHeapStart() };
        let cpu_at = |i: u32| D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: cpu0.ptr + ((base_idx + i) * self.heap_inc) as usize,
        };

        let srvs: [&ID3D12Resource; 8] = [
            &traced.probes.resource,
            &traced.requests.resource,
            &traced.hits.resource,
            &traced.view.resource,
            &traced.world.resource,
            &traced.exposure.resource,
            &traced.sun.resource,
            objects.map_or(&self.dummy_buf, |b| &b.resource),
        ];
        for (i, res) in srvs.iter().enumerate() {
            self.write_raw_srv(cpu_at(i as u32), res);
            list.keep(*res);
        }

        let uavs: [&ID3D12Resource; 13] = [
            radiance.map_or(&self.dummy_buf, |b| &b.resource),
            &traced.distances.resource,
            &traced.materials.resource,
            &traced.bins.resource,
            &self.slots,
            &self.cells,
            &self.pasts,
            &self.sides,
            &self.sums,
            &self.regions,
            &self.queue,
            &self.touched,
            &self.counters,
        ];
        for (i, res) in uavs.iter().enumerate() {
            self.write_raw_uav(cpu_at(8 + i as u32), res);
            if i < 4 {
                list.keep(*res);
            }
        }

        D3D12_GPU_DESCRIPTOR_HANDLE {
            ptr: gpu0.ptr + u64::from(base_idx * self.heap_inc),
        }
    }

    fn reset_counters(&self, list: &HostList) {
        let to_copy = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(Some(self.counters.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: D3D12_RESOURCE_STATE_COMMON,
                    StateAfter: D3D12_RESOURCE_STATE_COPY_DEST,
                }),
            },
        };
        let to_common = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: std::mem::ManuallyDrop::new(Some(self.counters.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: D3D12_RESOURCE_STATE_COPY_DEST,
                    StateAfter: D3D12_RESOURCE_STATE_COMMON,
                }),
            },
        };
        unsafe {
            list.list.ResourceBarrier(&[to_copy]);
            list.list.CopyBufferRegion(&self.counters, 0, &self.counters_init, 0, 40);
            list.list.ResourceBarrier(&[to_common]);
        }
    }
}

fn uav_barrier_all(list: &HostList) {
    let b = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        ..Default::default()
    };
    unsafe { list.list.ResourceBarrier(&[b]) };
}

fn resolve_buffer(view: Option<View>, min_bytes: u64) -> Option<BufRef> {
    let view = view?;
    let (shadow, addr, bytes) = match view {
        View::Constant(addr, size) => {
            if addr == 0 || u64::from(size) < min_bytes {
                return None;
            }
            let found = crate::shadow::find(addr, u64::from(size))?;
            (found, addr, u64::from(size))
        }
        _ => {
            let (copy, addr, bytes) = crate::descriptor::host::try_buffer_copy(&view).ok().flatten()?;
            if bytes < min_bytes {
                return None;
            }
            (copy.shared(), addr, bytes)
        }
    };
    let offset = shadow.offset_in(addr)?;
    if !offset.is_multiple_of(4) || shadow.left(addr) < min_bytes {
        return None;
    }
    Some(BufRef {
        resource: shadow.buffer.clone(),
        guest_addr: addr,
        offset: u32::try_from(offset).ok()?,
        bytes: u32::try_from(bytes.min(u64::from(u32::MAX))).ok()?,
    })
}

fn resolve_const_at(view: Option<View>, min_bytes: u64, extra_off: u32) -> Option<BufRef> {
    let mut b = resolve_buffer(view, min_bytes)?;
    b.offset = b.offset.checked_add(extra_off)?;
    Some(b)
}

fn capture_traced(lookup: &dyn Fn(usize, u64) -> Option<View>, binned: bool) -> Option<TracedBindings> {
    let at = |slot: u64| if binned { slot } else { slot.saturating_sub(2) } * 8;
    let probes = resolve_buffer(lookup(1, at(7)), 12)?;
    let probe_count = probes.bytes / 12;
    if probe_count == 0 || probe_count > 65535 {
        return None;
    }
    let rays = probe_count.checked_mul(RAYS_PER_PROBE)?;
    let requests = resolve_buffer(lookup(0, 7 * 8), u64::from(rays) * 4)?;
    let distances = resolve_buffer(lookup(1, at(4)), u64::from(rays) * 2)?;
    let materials = resolve_buffer(lookup(1, at(10)), u64::from(rays) * 2)?;
    let hits = resolve_buffer(lookup(1, at(11)), u64::from(rays) * 12)?;
    let bins = resolve_buffer(lookup(1, at(8)), 4)?;
    let bin_count = bins.bytes / 4;
    let view = resolve_const_at(lookup(1, at(5)), 0x54, 0)?;
    let world = resolve_const_at(lookup(1, at(13)), 0xd0, 0xc0)?;
    let exposure = resolve_const_at(lookup(0, 23 * 8), 12, 0)?;
    let sun = resolve_const_at(lookup(0, 28 * 8), 0xf8, 0xec)?;
    Some(TracedBindings {
        probes,
        requests,
        distances,
        materials,
        hits,
        bins,
        view,
        world,
        exposure,
        sun,
        rays,
        bin_count,
    })
}

fn build_params(
    cache: &GpuCache,
    traced: &TracedBindings,
    now: u32,
    radiance: Option<&BufRef>,
    objects: Option<&(BufRef, u32)>,
) -> FrameParams {
    FrameParams {
        now,
        rays: traced.rays,
        bin_count: traced.bin_count,
        slot_mask: cache.slots_count - 1,
        region_mask: REGIONS - 1,
        queue_length: QUEUE_LEN,
        touched_length: cache.slots_count,
        object_count: objects.map_or(0, |(_, c)| *c),
        has_radiance: u32::from(radiance.is_some()),
        probes_off: traced.probes.offset,
        requests_off: traced.requests.offset,
        radiance_off: radiance.map_or(0, |b| b.offset),
        distances_off: traced.distances.offset,
        materials_off: traced.materials.offset,
        hits_off: traced.hits.offset,
        bins_off: traced.bins.offset,
        view_off: traced.view.offset,
        world_off: traced.world.offset,
        exposure_off: traced.exposure.offset,
        sun_off: traced.sun.offset,
        objects_off: objects.map_or(0, |(b, _)| b.offset),
        pad0: 0,
    }
}

fn bind_and_push(list: &HostList, cache: &GpuCache, gpu_table: D3D12_GPU_DESCRIPTOR_HANDLE, params: &FrameParams) {
    let heaps = [Some(cache.heap.clone())];
    unsafe {
        list.list.SetDescriptorHeaps(&heaps);
        list.list.SetComputeRootSignature(&cache.root);
        list.list.SetComputeRoot32BitConstants(0, 22, (params as *const FrameParams).cast(), 0);
        list.list.SetComputeRootDescriptorTable(1, gpu_table);
    }
}

fn run_lookup(list: &HostList, lookup: &dyn Fn(usize, u64) -> Option<View>) -> bool {
    let Some(sort_bins) = resolve_buffer(lookup(1, 1 * 8), 4) else { return false };
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let Some(traced) = pending.traced.take_if(|t| t.bins.guest_addr == sort_bins.guest_addr) else {
        return false;
    };
    let Some(cache) = GpuCache::get() else { return false };
    let now = cache.now.fetch_add(1, Relaxed) + 1;
    let last_radiance = pending.last_radiance.clone();
    let last_objects = pending.last_objects.clone();
    pending.active = Some((traced.clone(), now));
    drop(pending);

    let last = std::mem::replace(&mut *cache.last_used.lock().unwrap_or_else(|e| e.into_inner()), Instant::now());
    let _stale = now == 1 || last.elapsed() > REST;

    cache.reset_counters(list);
    uav_barrier_all(list);

    let gpu_table = cache.bind_table(list, &traced, last_radiance.as_ref(), last_objects.as_ref().map(|(b, _)| b));
    let params = build_params(cache, &traced, now, last_radiance.as_ref(), last_objects.as_ref());
    bind_and_push(list, cache, gpu_table, &params);
    unsafe {
        list.list.SetPipelineState(&cache.pso_lookup);
        list.list.Dispatch(traced.rays / RAYS_PER_PROBE, 2, 1);
    }
    uav_barrier_all(list);
    true
}

fn run_learn(list: &HostList, lookup: &dyn Fn(usize, u64) -> Option<View>) -> bool {
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    let Some((traced, now)) = pending.active.take() else { return false };
    let Some(req) = resolve_buffer(lookup(0, 7 * 8), 4) else { return false };
    if req.guest_addr != traced.requests.guest_addr {
        return false;
    }
    let Some(radiance) = resolve_buffer(lookup(1, 4 * 8), u64::from(traced.rays) * 4) else { return false };
    let objects = resolve_buffer(lookup(1, 7 * 8), 64).map(|b| {
        let count = (b.bytes / 64).min(0xffff);
        (b, count)
    });
    pending.last_radiance = Some(radiance.clone());
    if let Some(obj) = &objects {
        pending.last_objects = Some(obj.clone());
    }
    drop(pending);

    let Some(cache) = GpuCache::get() else { return false };
    uav_barrier_all(list);

    let gpu_table = cache.bind_table(list, &traced, Some(&radiance), objects.as_ref().map(|(b, _)| b));
    let params = build_params(cache, &traced, now, Some(&radiance), objects.as_ref());
    bind_and_push(list, cache, gpu_table, &params);

    unsafe {
        list.list.SetPipelineState(&cache.pso_learn);
        list.list.ExecuteIndirect(&cache.dispatch_sig, 1, &cache.counters, 0, None, 0);
    }
    uav_barrier_all(list);
    unsafe {
        list.list.SetPipelineState(&cache.pso_settle);
        list.list.ExecuteIndirect(&cache.dispatch_sig, 1, &cache.counters, 16, None, 0);
    }
    uav_barrier_all(list);
    unsafe {
        list.list.SetPipelineState(&cache.pso_regions);
        list.list.Dispatch(REGIONS / 64, 1, 1);
    }
    uav_barrier_all(list);

    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| tracing::info!(rays = traced.rays, "light_cache: GPU GI radiance cache active"));
    true
}

/// Called from `draw.rs` BEFORE a title compute `Dispatch` or `ExecuteIndirect(DISPATCH)`.
/// Returns `true` if foreign D3D12 compute passes were recorded (so caller must restore title state).
pub(crate) fn on_dispatched(
    list: &HostList,
    hash: &str,
    lookup: &dyn Fn(usize, u64) -> Option<View>,
) -> bool {
    if hash.is_empty() || !enabled() || !crate::bvh::hooked() {
        return false;
    }
    let step = match step_of_hash(hash) {
        Some(s) => s,
        None => {
            if SORTED_HASH.get().is_none() || SHADED_HASH.get().is_none() {
                let (want_sort, want_shade) = {
                    let p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
                    (
                        SORTED_HASH.get().is_none().then(|| p.traced.as_ref().map(|t| t.bins.guest_addr)).flatten(),
                        SHADED_HASH.get().is_none().then(|| p.active.as_ref().map(|(t, _)| (t.requests.guest_addr, t.rays))).flatten(),
                    )
                };
                if let Some(bins_va) = want_sort
                    && let Some(sort_bins) = resolve_buffer(lookup(1, 1 * 8), 4)
                    && sort_bins.guest_addr == bins_va
                {
                    let _ = SORTED_HASH.set(hash.to_owned());
                    tracing::info!(hash, "light_cache: auto-discovered Step::Sorted compute shader");
                    return run_lookup(list, lookup);
                }
                if let Some((req_va, rays)) = want_shade
                    && let Some(req) = resolve_buffer(lookup(0, 7 * 8), 4)
                    && req.guest_addr == req_va
                    && resolve_buffer(lookup(1, 4 * 8), u64::from(rays) * 4).is_some()
                {
                    let _ = SHADED_HASH.set(hash.to_owned());
                    tracing::info!(hash, "light_cache: auto-discovered Step::Shaded compute shader");
                    return run_learn(list, lookup);
                }
            }
            return false;
        }
    };
    match step {
        Step::Traced { binned } => {
            let captured = capture_traced(lookup, binned);
            static ONCE_CAPTURE: std::sync::Once = std::sync::Once::new();
            ONCE_CAPTURE.call_once(|| {
                if let Some(t) = &captured {
                    tracing::info!(
                        hash,
                        binned,
                        rays = t.rays,
                        bins = t.bin_count,
                        "light_cache: captured ScreenProbes_TraceRays bindings"
                    );
                } else {
                    let at = |slot: u64| if binned { slot } else { slot.saturating_sub(2) } * 8;
                    tracing::warn!(
                        hash,
                        binned,
                        probes = resolve_buffer(lookup(1, at(7)), 12).is_some(),
                        req = resolve_buffer(lookup(0, 7 * 8), 4).is_some(),
                        dist = resolve_buffer(lookup(1, at(4)), 2).is_some(),
                        mat = resolve_buffer(lookup(1, at(10)), 2).is_some(),
                        hits = resolve_buffer(lookup(1, at(11)), 12).is_some(),
                        bins = resolve_buffer(lookup(1, at(8)), 4).is_some(),
                        view = resolve_const_at(lookup(1, at(5)), 0x54, 0).is_some(),
                        world = resolve_const_at(lookup(1, at(13)), 0xd0, 0xc0).is_some(),
                        exp = resolve_const_at(lookup(0, 23 * 8), 12, 0).is_some(),
                        sun = resolve_const_at(lookup(0, 28 * 8), 0xf8, 0xec).is_some(),
                        "light_cache: ScreenProbes_TraceRays matched but buffer layout differed"
                    );
                }
            });
            PENDING.lock().unwrap_or_else(|e| e.into_inner()).traced = captured;
            false
        }
        Step::Reflected { binned } => {
            static ONCE_REFL: std::sync::Once = std::sync::Once::new();
            ONCE_REFL.call_once(|| {
                let at = |slot: u64| if binned { slot } else { slot.saturating_sub(1) } * 8;
                tracing::info!(
                    hash,
                    binned,
                    hits = resolve_buffer(lookup(1, at(16)), 4).is_some(),
                    bins = resolve_buffer(lookup(1, at(15)), 4).is_some(),
                    special = resolve_buffer(lookup(1, at(11)), 4).is_some(),
                    view = resolve_const_at(lookup(1, at(6)), 0x54, 0).is_some(),
                    world = resolve_const_at(lookup(1, at(21)), 0xd0, 0xc0).is_some(),
                    "light_cache: detected RaytraceVBuffer reflection pass (Phase 2 ready)"
                );
            });
            false
        }
        Step::Sorted => run_lookup(list, lookup),
        Step::Shaded => run_learn(list, lookup),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a_matches_pengvin_and_steps_map_correctly() {
        assert_eq!(program_id(b""), 0x811c_9dc5);
        assert_eq!(step_of_id(0x49fe_ac3c), Some(Step::Traced { binned: true }));
        assert_eq!(step_of_id(0xf3b0_6f07), Some(Step::Traced { binned: true }));
        assert_eq!(step_of_id(0x0fd6_e973), Some(Step::Traced { binned: false }));
        assert_eq!(step_of_id(0xf00b_97d0), Some(Step::Sorted));
        assert_eq!(step_of_id(0xea66_71fd), Some(Step::Shaded));
        assert_eq!(step_of_id(0xdead_beef), None);
        assert_eq!(step_of_hash("f22a76fcb967ee59"), Some(Step::Traced { binned: true }));
        assert_eq!(step_of_hash("8dd8d739047fe557"), Some(Step::Sorted));
        assert_eq!(step_of_hash("b48d48f8304e5bd3"), Some(Step::Shaded));
        assert_eq!(step_of_hash("6d7fe7745ab9c6d8"), Some(Step::Reflected { binned: true }));
    }

    #[test]
    fn tight_budget_uses_compact_slot_table() {
        assert_eq!(slot_count_for_budget(true), 1 << 18);
        assert_eq!(slot_count_for_budget(false), 1 << 19);
    }

    #[test]
    fn dxil_blobs_are_non_empty_dxbc_containers() {
        for blob in [LOOKUP_DXIL, LEARN_DXIL, SETTLE_DXIL, REGIONS_DXIL] {
            assert!(blob.len() > 256);
            assert_eq!(&blob[..4], b"DXBC");
        }
    }
}
