// Open Image Denoise's networks on Metal in a fraction of the memory.
//
// OIDN gives every convolution its own MPSGraph, and each graph keeps a private
// heap for as long as the filter lives: 0.5 to 2.7 GB for a 1080p frame, none of
// it counted by maxMemoryMB. This runs the same network, with the weights OIDN
// ships, the same arithmetic before and after it and the same MPSGraph
// convolutions, in windows:
//
//  - Layers are grouped by resolution. A group only looks a few pixels around
//    itself, so it runs in small windows that overlap by 8 or 16. Only the skip
//    connections, at half resolution and below, are held whole.
//  - All windows share one set of buffers and one graph per group.
//
// Run over a whole picture at once, the result is bit for bit OIDN's. Windows
// move some values by one half-float step, as OIDN's own tiles do.
//
// The functions mirror the part of OIDN's C API that Studio uses. Without a
// supported network, a device hands everything to OIDN itself.
//
// The network and the arithmetic around it are those of Open Image Denoise 2
// (Copyright Intel Corporation, Apache License 2.0).
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <MetalPerformanceShaders/MetalPerformanceShaders.h>
#import <MetalPerformanceShadersGraph/MetalPerformanceShadersGraph.h>
#include <algorithm>
#include <cmath>
#include <cstring>
#include <dlfcn.h>
#include <limits>
#include <map>
#include <memory>
#include <string>
#include <vector>

extern "C" {
typedef void* OidnRef;
typedef bool (*Monitor)(void*, double);
OidnRef oidnNewMetalDevice(const void* queues, int count);
void oidnCommitDevice(OidnRef);
void oidnReleaseDevice(OidnRef);
int oidnGetDeviceError(OidnRef, const char**);
void oidnSyncDevice(OidnRef);
OidnRef oidnNewSharedBufferFromMetal(OidnRef, const void*);
void oidnReleaseBuffer(OidnRef);
OidnRef oidnNewFilter(OidnRef, const char*);
void oidnReleaseFilter(OidnRef);
void oidnSetFilterImage(OidnRef, const char*, OidnRef, int, size_t, size_t, size_t, size_t, size_t);
void oidnUnsetFilterImage(OidnRef, const char*);
void oidnSetFilterBool(OidnRef, const char*, bool);
void oidnSetFilterInt(OidnRef, const char*, int);
void oidnSetFilterFloat(OidnRef, const char*, float);
void oidnSetFilterProgressMonitorFunction(OidnRef, Monitor, void*);
void oidnCommitFilter(OidnRef);
void oidnExecuteFilterAsync(OidnRef);
}

namespace {

enum { kInvalid = 2, kUnknown = 1, kCancelled = 6 };
constexpr float kMaxHdr = 65504.f;

// ---------------------------------------------------------------- Weights

struct Tensor { std::vector<int> dims; const char* data; };
using Weights = std::map<std::string, Tensor>;

// OIDN's weights archive. The blob is part of a library that was already
// loaded; the checks are for a future version that lays it out differently.
bool parse(const char* blob, Weights& out) {
  auto read = [&](const char*& p, auto value) { memcpy(&value, p, sizeof value); p += sizeof value; return value; };
  const char* p = blob;
  if (read(p, uint16_t()) != 0x41D7 || read(p, uint8_t()) != 2) return false;
  p = blob + 4;
  p = blob + read(p, uint64_t());
  uint32_t count = read(p, uint32_t());
  if (count == 0 || count > 256) return false;
  while (count--) {
    int length = read(p, uint16_t());
    std::string name(p, length);
    p += length;
    Tensor t;
    int rank = read(p, uint8_t());
    if (rank != 1 && rank != 4) return false;
    for (int i = 0; i < rank; i++) t.dims.push_back(int(read(p, uint32_t())));
    if (std::string(p, rank) != (rank == 1 ? "x" : "oihw")) return false;
    p += rank;
    if (read(p, char()) != 'h') return false;
    t.data = blob + read(p, uint64_t());
    out[name] = t;
  }
  return true;
}

const void* symbol(const char* name) {
  if (void* p = dlsym(RTLD_DEFAULT, name)) return p;
  // The core library sits beside the one that is linked.
  static void* core = [] {
    Dl_info info;
    if (!dladdr((const void*)&oidnNewFilter, &info) || !info.dli_fname) return (void*)nullptr;
    @autoreleasepool {
      NSString* path = [@(info.dli_fname) stringByResolvingSymlinksInPath];
      NSString* file = [path.lastPathComponent stringByReplacingOccurrencesOfString:@"OpenImageDenoise" withString:@"OpenImageDenoise_core"];
      return dlopen([path.stringByDeletingLastPathComponent stringByAppendingPathComponent:file].UTF8String, RTLD_LAZY | RTLD_LOCAL);
    }
  }();
  return core ? dlsym(core, name) : nullptr;
}

enum Model { kBeauty, kBeautyLarge, kAlbedo, kAlbedoLarge, kNormal, kNormalLarge, kBeautySmall, kUnused, kLightmap, kModels };  // Large ones are odd.

const Weights* weights(int model) {
  static Weights loaded[kModels];
  static bool ok[kModels];
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    const char* names[kModels] = {
      "_ZN4oidn5blobs7weights16rt_hdr_calb_cnrmE", "_ZN4oidn5blobs7weights22rt_hdr_calb_cnrm_largeE",
      "_ZN4oidn5blobs7weights6rt_albE", "_ZN4oidn5blobs7weights12rt_alb_largeE",
      "_ZN4oidn5blobs7weights6rt_nrmE", "_ZN4oidn5blobs7weights12rt_nrm_largeE",
      "_ZN4oidn5blobs7weights22rt_hdr_calb_cnrm_smallE", nullptr,
      "_ZN4oidn5blobs7weights14rtlightmap_hdrE",
    };
    const char* base[] = {"enc_conv0", "enc_conv1", "enc_conv2", "enc_conv3", "enc_conv4", "dec_conv0"};
    const char* large[] = {"enc_conv1a", "enc_conv1b", "enc_conv2a", "enc_conv2b", "enc_conv3a", "enc_conv3b", "enc_conv4a", "enc_conv4b", "dec_conv1c"};
    const char* both[] = {"enc_conv5a", "enc_conv5b", "dec_conv4a", "dec_conv4b", "dec_conv3a", "dec_conv3b", "dec_conv2a", "dec_conv2b", "dec_conv1a", "dec_conv1b"};
    for (int i = 0; i < kModels; i++) {
      auto blob = names[i] ? (const char*)symbol(names[i]) : nullptr;
      if (!blob || !parse(blob, loaded[i])) continue;
      auto has = [&](const char* n) {
        auto w = loaded[i].find(std::string(n) + ".weight"), b = loaded[i].find(std::string(n) + ".bias");
        return w != loaded[i].end() && b != loaded[i].end() && w->second.dims.size() == 4 && b->second.dims.size() == 1
          && w->second.dims[0] == b->second.dims[0] && w->second.dims[2] == 3 && w->second.dims[3] == 3;
      };
      bool all = std::all_of(std::begin(both), std::end(both), has);
      if (i & 1) all = all && std::all_of(std::begin(large), std::end(large), has);
      else all = all && std::all_of(std::begin(base), std::end(base), has);
      // One layer more than expected is another network.
      ok[i] = all && loaded[i].size() == 2 * (std::size(both) + (i & 1 ? std::size(large) : std::size(base)));
    }
  });
  return ok[model] ? &loaded[model] : nullptr;
}

// ---------------------------------------------------------------- Kernels

// Field for field what the kernels below read.
struct Params {
  int32_t width, height;           // of the picture
  int32_t x, y;                    // of the window in the picture
  int32_t row;                     // values between rows of the window's tensor
  int32_t channels;
  int32_t kind;                    // 0 HDR colour with guides, 1 albedo, 2 normal, 3 HDR light map
  int32_t skip_x, skip_y;          // window pixels left out of the output
  int32_t strides[4][3];           // floats: offset, between pixels, between rows
};

const char* const kSource = R"(
#include <metal_stdlib>
using namespace metal;
struct Params { int width, height, x, y, row, channels, kind, skip_x, skip_y; int strides[4][3]; };

// OIDN's transfer functions.
namespace pu {
constant float a = 1.41283765e+03f, b = 1.64593172e+00f, c = 4.31384981e-01f, d = -2.94139609e-03f;
constant float e = 1.92653254e-01f, f = 6.26026094e-03f, g = 9.98620152e-01f;
constant float y0 = 1.57945760e-06f, y1 = 3.22087631e-02f, x0 = 2.23151711e-03f, x1 = 3.70974749e-01f;
float forward(float y) { if (y <= y0) return a * y; else if (y <= y1) return b * pow(y, c) + d; else return e * log(y + f) + g; }
float inverse(float x) { if (x <= x0) return x / a; else if (x <= x1) return pow((x - d) / b, 1.f / c); else return exp((x - g) / e) - f; }
}
namespace srgb {
constant float a = 12.92f, b = 1.055f, c = 1.f / 2.4f, d = -0.055f, y0 = 0.0031308f, x0 = 0.04045f;
float forward(float y) { if (y <= y0) return a * y; else return b * pow(y, c) + d; }
float inverse(float x) { if (x <= x0) return x / a; else return pow((x - d) / b, 1.f / c); }
}
float3 clean(float3 v) { return select(v, float3(0), isnan(v)); }
float3 load(device const float* p, constant int* s, int x, int y) {
  p += size_t(s[0]) + size_t(y) * s[2] + size_t(x) * s[1];
  return float3(p[0], p[1], p[2]);
}

kernel void exposure_bins(device const float* color [[buffer(0)]], device float* bins [[buffer(1)]], constant Params& p [[buffer(2)]],
    uint2 group [[threadgroup_position_in_grid]], uint2 groups [[threadgroups_per_grid]],
    uint2 local [[thread_position_in_threadgroup]], uint id [[thread_index_in_threadgroup]], threadgroup float* sums [[threadgroup(0)]]) {
  const int2 size(p.width, p.height), begin = int2(group) * size / int2(groups), end = int2(group + 1) * size / int2(groups);
  const int2 at = begin + int2(local);
  float L = 0;
  if (all(at < end)) {
    float3 c = clamp(clean(load(color, p.strides[0], at.x, at.y)), 0.f, FLT_MAX);
    L = 0.212671f * c.x + 0.715160f * c.y + 0.072169f * c.z;
  }
  sums[id] = L;
  for (uint i = 128; i > 0; i >>= 1) {
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (id < i) sums[id] += sums[id + i];
  }
  if (id == 0) bins[group.y * groups.x + group.x] = sums[0] / float((end.y - begin.y) * (end.x - begin.x));
}

kernel void exposure_reduce(device const float* bins [[buffer(0)]], device float* sums [[buffer(1)]], device int* counts [[buffer(2)]], constant int& size [[buffer(3)]],
    uint global [[thread_position_in_grid]], uint stride [[threads_per_grid]], uint id [[thread_index_in_threadgroup]], uint group [[threadgroup_position_in_grid]],
    threadgroup float* s [[threadgroup(0)]], threadgroup int* n [[threadgroup(1)]]) {
  float sum = 0;
  int count = 0;
  for (int i = global; i < size; i += stride) {
    const float L = bins[i];
    if (L > 1e-8f) { sum += log2(L); ++count; }
  }
  s[id] = sum;
  n[id] = count;
  for (uint i = 512; i > 0; i >>= 1) {
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (id < i) { s[id] += s[id + i]; n[id] += n[id + i]; }
  }
  if (id == 0) { sums[group] = s[0]; counts[group] = n[0]; }
}

kernel void exposure_finish(device const float* sums [[buffer(0)]], device const int* counts [[buffer(1)]], device float* result [[buffer(2)]], constant int& size [[buffer(3)]],
    uint id [[thread_index_in_threadgroup]], threadgroup float* s [[threadgroup(0)]], threadgroup int* n [[threadgroup(1)]]) {
  s[id] = int(id) < size ? sums[id] : 0;
  n[id] = int(id) < size ? counts[id] : 0;
  for (uint i = 512; i > 0; i >>= 1) {
    threadgroup_barrier(mem_flags::mem_threadgroup);
    if (id < i) { s[id] += s[id + i]; n[id] += n[id + i]; }
  }
  if (id == 0) *result = n[0] > 0 ? 0.18f / exp2(s[0] / float(n[0])) : 1.f;
}

// The picture as the network reads it, black past its edges.
kernel void prepare(device const float* color [[buffer(0)]], device const float* albedo [[buffer(1)]], device const float* normal [[buffer(2)]],
    device half* out [[buffer(3)]], constant Params& p [[buffer(4)]], device const float& scale [[buffer(5)]], uint2 id [[thread_position_in_grid]]) {
  const int x = int(id.x) + p.x, y = int(id.y) + p.y;
  float v[9] = {};
  if (x < p.width && y < p.height) {
    float3 c = load(color, p.strides[0], x, y);
    if (p.kind == 0) {
      c = clamp(clean(c * scale), 0.f, FLT_MAX);
      c = float3(pu::forward(c.x), pu::forward(c.y), pu::forward(c.z)) * NORM;
      const float3 a = clamp(clean(load(albedo, p.strides[1], x, y)), 0.f, 1.f);
      const float3 n = clamp(clean(load(normal, p.strides[2], x, y)), -1.f, 1.f) * 0.5f + 0.5f;
      v[3] = a.x; v[4] = a.y; v[5] = a.z;
      v[6] = n.x; v[7] = n.y; v[8] = n.z;
    } else if (p.kind == 1) {
      c = clamp(clean(c), 0.f, 1.f);
      c = float3(srgb::forward(c.x), srgb::forward(c.y), srgb::forward(c.z));
    } else if (p.kind == 2) {
      c = clamp(clean(c), -1.f, 1.f) * 0.5f + 0.5f;
    } else {
      c = log(clamp(clean(c * scale), 0.f, FLT_MAX) + 1.f) * LOG_NORM;
    }
    v[0] = c.x; v[1] = c.y; v[2] = c.z;
  }
  device half* o = out + size_t(id.y) * p.row + size_t(id.x) * p.channels;
  for (int i = 0; i < p.channels; i++) o[i] = half(v[i]);
}

kernel void finish(device const half* in [[buffer(0)]], device float* out [[buffer(1)]], constant Params& p [[buffer(2)]], device const float& scale [[buffer(3)]],
    uint2 id [[thread_position_in_grid]]) {
  device const half* i = in + size_t(id.y + p.skip_y) * p.row + size_t(id.x + p.skip_x) * 3;
  float3 v = clamp(clean(float3(i[0], i[1], i[2])), 0.f, FLT_MAX);
  if (p.kind == 0) {
    v = float3(pu::inverse(v.x * RCP_NORM), pu::inverse(v.y * RCP_NORM), pu::inverse(v.z * RCP_NORM));
    v = v * (scale != 0.f ? 1.f / scale : 0.f);
  } else if (p.kind == 1) {
    v = min(float3(srgb::inverse(v.x), srgb::inverse(v.y), srgb::inverse(v.z)), 1.f);
  } else if (p.kind == 2) {
    v = min(max(v * 2.f - 1.f, -1.f), 1.f);
  } else {
    v = exp(v * LOG_RCP_NORM) - 1.f;
    v = v * (scale != 0.f ? 1.f / scale : 0.f);
  }
  device float* o = out + size_t(p.strides[3][0]) + size_t(id.y + p.y + p.skip_y) * p.strides[3][2] + size_t(id.x + p.x + p.skip_x) * p.strides[3][1];
  o[0] = v.x; o[1] = v.y; o[2] = v.z;
}

// Part of one tensor to part of another. x: values, offsets and rows alike.
kernel void copy(device const half* from [[buffer(0)]], device half* to [[buffer(1)]], constant uint4& at [[buffer(2)]], uint2 id [[thread_position_in_grid]]) {
  to[size_t(at.z) + size_t(id.y) * at.w + id.x] = from[size_t(at.x) + size_t(id.y) * at.y + id.x];
}
)";

struct Kernels { id<MTLComputePipelineState> bins, reduce, fold, prepare, finish, copy; };

const Kernels* kernels(id<MTLDevice> device) {
  static std::map<void*, Kernels> made;
  static NSLock* lock = [NSLock new];
  [lock lock];
  auto& k = made[(__bridge void*)device];
  if (!k.copy) {
    // Exact constants: OIDN works them out on the processor.
    const float rcp = 1.92653254e-01f * std::log(kMaxHdr + 6.26026094e-03f) + 9.98620152e-01f, norm = 1.f / rcp;
    const float log_rcp = std::log(kMaxHdr + 1.f), log_norm = 1.f / log_rcp;
    auto bits = [](float f) { uint32_t u; memcpy(&u, &f, 4); return [NSString stringWithFormat:@"as_type<float>(%uu)", u]; };
    MTLCompileOptions* options = [MTLCompileOptions new];
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    options.fastMathEnabled = NO;
#pragma clang diagnostic pop
    options.preprocessorMacros = @{@"NORM": bits(norm), @"RCP_NORM": bits(rcp), @"LOG_NORM": bits(log_norm), @"LOG_RCP_NORM": bits(log_rcp)};
    NSError* error = nil;
    id<MTLLibrary> library = [device newLibraryWithSource:@(kSource) options:options error:&error];
    auto pipeline = [&](NSString* name) -> id<MTLComputePipelineState> {
      id<MTLFunction> f = [library newFunctionWithName:name];
      return f ? [device newComputePipelineStateWithFunction:f error:&error] : nil;
    };
    k = {pipeline(@"exposure_bins"), pipeline(@"exposure_reduce"), pipeline(@"exposure_finish"), pipeline(@"prepare"), pipeline(@"finish"), pipeline(@"copy")};
    if (!k.bins || !k.reduce || !k.fold || !k.prepare || !k.finish || k.reduce.maxTotalThreadsPerThreadgroup < 1024) {
      NSLog(@"Studio denoiser kernels unavailable: %@", error);
      k.copy = nil;
    }
  }
  [lock unlock];
  return k.copy ? &k : nullptr;
}

// ---------------------------------------------------------------- Network

int up16(int v) { return (v + 15) & ~15; }

// Tensors that pass between groups. `level`: halvings of the resolution.
enum Name { kIn, kP1, kP2, kP3, kP4, kE5, kD4, kD3, kOut, kNames };
constexpr int kLevel[kNames] = {0, 1, 2, 3, 4, 4, 3, 2, 0};

struct Group {
  std::vector<Name> in;
  Name out;
  int finest() const { int l = 4; for (Name i : in) l = std::min(l, kLevel[i]); return l; }
  // Pixels its layers see past a window: one for each convolution, at most
  // two at its finest resolution. The last group has five on two resolutions.
  int margin() const { return std::max(8, 2 << finest()); }
};
const Group kGroups[] = {
  {{kIn}, kP1}, {{kP1}, kP2}, {{kP2}, kP3}, {{kP3}, kP4}, {{kP4}, kE5}, {{kE5, kP3}, kD4}, {{kD4, kP2}, kD3}, {{kD3, kP1, kIn}, kOut},
};
constexpr int kGroupCount = 8;

struct Builder {
  MPSGraph* graph;
  const Weights& w;
  using T = MPSGraphTensor*;

  T constant(const Tensor& t, int from, int to) {
    if (t.dims.size() == 1) {
      return [graph constantWithData:[NSData dataWithBytes:t.data length:size_t(t.dims[0]) * 2]
                               shape:@[@1, @1, @1, @(t.dims[0])] dataType:MPSDataTypeFloat16];
    }
    const size_t kernel = size_t(t.dims[2]) * t.dims[3] * 2;
    NSMutableData* data = [NSMutableData dataWithCapacity:kernel * t.dims[0] * (to - from)];
    for (int o = 0; o < t.dims[0]; o++) [data appendBytes:t.data + (size_t(o) * t.dims[1] + from) * kernel length:(to - from) * kernel];
    return [graph constantWithData:data shape:@[@(t.dims[0]), @(to - from), @(t.dims[2]), @(t.dims[3])] dataType:MPSDataTypeFloat16];
  }
  T convolve(T x, const Tensor& t, int from, int to) {
    auto d = [MPSGraphConvolution2DOpDescriptor descriptorWithStrideInX:1 strideInY:1 dilationRateInX:1 dilationRateInY:1 groups:1
                paddingStyle:MPSGraphPaddingStyleTF_SAME dataLayout:MPSGraphTensorNamedDataLayoutNHWC weightsLayout:MPSGraphTensorNamedDataLayoutOIHW];
    return [graph convolution2DWithSourceTensor:x weightsTensor:constant(t, from, to) descriptor:d name:nil];
  }
  T finish(T x, const std::string& name) {
    x = [graph additionWithPrimaryTensor:x secondaryTensor:constant(w.at(name + ".bias"), 0, 0) name:nil];
    return [graph reLUWithTensor:x name:nil];
  }
  T conv(const char* name, T x) {
    const Tensor& t = w.at(std::string(name) + ".weight");
    return finish(convolve(x, t, 0, t.dims[1]), name);
  }
  T pool(T x) {
    auto d = [MPSGraphPooling2DOpDescriptor descriptorWithKernelWidth:2 kernelHeight:2 strideInX:2 strideInY:2
                paddingStyle:MPSGraphPaddingStyleTF_SAME dataLayout:MPSGraphTensorNamedDataLayoutNHWC];
    return [graph maxPooling2DWithSourceTensor:x descriptor:d name:nil];
  }
  // Twice the size, joined with the skip connection. Two convolutions added
  // up, as OIDN has them, so that rounding is the same.
  T join(const char* name, T x, T skip) {
    const Tensor& t = w.at(std::string(name) + ".weight");
    const int split = x.shape[3].intValue;
    x = [graph resizeTensor:x size:@[skip.shape[1], skip.shape[2]] mode:MPSGraphResizeNearest centerResult:true alignCorners:false
                     layout:MPSGraphTensorNamedDataLayoutNHWC name:nil];
    x = [graph additionWithPrimaryTensor:convolve(x, t, 0, split) secondaryTensor:convolve(skip, t, split, t.dims[1]) name:nil];
    return finish(x, name);
  }
  T group(int index, NSArray<MPSGraphTensor*>* in, bool large) {
    T x = in[0];
    switch (index) {
      case 0: return large ? pool(conv("enc_conv1b", conv("enc_conv1a", x))) : pool(conv("enc_conv1", conv("enc_conv0", x)));
      case 1: return large ? pool(conv("enc_conv2b", conv("enc_conv2a", x))) : pool(conv("enc_conv2", x));
      case 2: return large ? pool(conv("enc_conv3b", conv("enc_conv3a", x))) : pool(conv("enc_conv3", x));
      case 3: return large ? pool(conv("enc_conv4b", conv("enc_conv4a", x))) : pool(conv("enc_conv4", x));
      case 4: return conv("enc_conv5b", conv("enc_conv5a", x));
      case 5: return conv("dec_conv4b", join("dec_conv4a", x, in[1]));
      case 6: return conv("dec_conv3b", join("dec_conv3a", x, in[1]));
      default:
        x = conv("dec_conv2b", join("dec_conv2a", x, in[1]));
        return conv(large ? "dec_conv1c" : "dec_conv0", conv("dec_conv1b", join("dec_conv1a", x, in[2])));
    }
  }
};

struct Size { int w, h; bool operator==(const Size& o) const { return w == o.w && h == o.h; } };

// One network at one size of tile, and the graphs' own memory with it.
struct Net {
  int model;
  Size tile;
  int channels[kNames];
  int weight;  // Pixels of its windows, to compare its memory by.
  Size window[kGroupCount];
  MPSGraphExecutable* graphs[kGroupCount];
  std::vector<size_t> order[kGroupCount];  // Which input each feed is.
  NSArray<NSNumber*>* shape(Name n, Size s) const { return @[@1, @(s.h >> kLevel[n]), @(s.w >> kLevel[n]), @(channels[n])]; }
  size_t bytes(Name n, Size s) const { return size_t(s.w >> kLevel[n]) * (s.h >> kLevel[n]) * channels[n] * 2; }
};

struct Place { bool lent = false; size_t at = 0; };
struct Image { id<MTLBuffer> buffer; int w = 0, h = 0; size_t offset = 0, pixel = 0, row = 0; };
struct Buffer { OidnRef oidn = nullptr; id<MTLBuffer> metal; };

struct Device {
  OidnRef oidn = nullptr;   // Set when OIDN does the work itself.
  id<MTLCommandQueue> queue;
  const Kernels* kernels = nullptr;
  int error = 0;
  std::string message, reported;
  std::vector<std::unique_ptr<Net>> nets;  // Used last at the back.
  id<MTLBuffer> whole, lent, slot[4], scale, bins, sums, counts, held;
  id<MTLCommandBuffer> last;

  void fail(int code, std::string text) { if (!error) { error = code; message = std::move(text); } }
  void wait() {
    if (!last) return;
    [last waitUntilCompleted];
    if (last.status == MTLCommandBufferStatusError) fail(kUnknown, last.error.localizedDescription.UTF8String ?: "GPU error");
    last = nil;
  }
  void release_idle() {
    wait();
    nets.clear();
    for (auto& b : slot) b = nil;
    whole = scale = bins = sums = counts = held = nil;
  }
  bool reserve(id<MTLBuffer> __strong& b, size_t bytes) {
    if (b && b.length >= bytes) return true;
    b = nil;
    b = [queue.device newBufferWithLength:std::max<size_t>(bytes, 16) options:MTLResourceStorageModePrivate];
    if (!b) fail(3, "out of memory");
  b.label = @"denoiser";
    return b != nil;
  }
  Place places[kNames];
  bool prepare(int model, Size tile);
  bool place(const Net&);
  void run(const Image&, const Image&, const Image&, const Image&, int model, int kind, float fixed, Monitor, void*);
};

// Pixels of one window of the full-size layers. Smaller windows need less
// memory and repeat more of their overlap.
constexpr int kWindowPixels = 32'000;
// Pixels of one tile. The skip connections of a tile are held whole.
constexpr int kTilePixels = 1'300'000;
// Pixels of the windows of all networks held between pictures.
constexpr int kHeldPixels = 150'000;

// How many windows of `size` cover `total`.
int cover(int total, int size, int margin) { return size >= total ? 1 : 1 + (total - size + size - 2 * margin - 1) / (size - 2 * margin); }

// The shape of windows of at most `most` pixels that repeats the least overlap.
Size window_for(Size tile, int most, int margin) {
  Size best{tile.w, tile.h};
  int64_t least = INT64_MAX;
  for (int parts = 1; parts <= 64; parts++) {
    const int w = std::min(tile.w, up16((tile.w + 2 * margin * (parts - 1) + parts - 1) / parts));
    if (w < std::min(tile.w, 64)) break;
    const int h = std::min(tile.h, std::max(most / w & ~15, 64));
    const int64_t work = int64_t(cover(tile.w, w, margin)) * cover(tile.h, h, margin) * w * h;
    if (work < least && (w * h <= most || parts == 1 || best.w * best.h > most)) { least = work; best = {w, h}; }
  }
  return best;
}

// Where the skip connections and what passes from one group to the next go.
// Two share a place where the last group to read one comes before the other is
// written. What fits goes to the lent buffer, the largest first.
bool Device::place(const Net& n) {
  size_t end[2] = {};
  auto put = [&](std::initializer_list<Name> together, Name later) {
    size_t bytes = 0;
    for (Name i : together) bytes += n.bytes(i, n.tile);
    bytes = std::max(bytes, n.bytes(later, n.tile));
    const bool fits = lent && end[1] + bytes <= lent.length;
    size_t to = places[later].at = end[fits];
    places[later].lent = fits;
    for (Name i : together) { places[i] = {fits, to}; to += n.bytes(i, n.tile); }
    end[fits] += bytes;
  };
  put({}, kP1);
  put({kP3, kE5}, kD3);
  put({}, kP2);
  put({kP4}, kD4);
  return reserve(whole, end[0]);
}

bool Device::prepare(int model, Size tile) {
  auto held = std::find_if(nets.begin(), nets.end(), [&](auto& n) { return n->model == model && n->tile == tile; });
  if (held != nets.end()) {
    std::rotate(held, held + 1, nets.end());
    return true;
  }
  const Weights& w = *weights(model);
  const bool large = model & 1;
  auto made = std::make_unique<Net>();
  Net& n = *made;
  n.model = model;
  n.tile = tile;
  auto channels = [&](const char* name, int d) { return w.at(std::string(name) + ".weight").dims[d]; };
  n.channels[kIn] = channels(large ? "enc_conv1a" : "enc_conv0", 1);
  n.channels[kP1] = channels(large ? "enc_conv1b" : "enc_conv1", 0);
  n.channels[kP2] = channels(large ? "enc_conv2b" : "enc_conv2", 0);
  n.channels[kP3] = channels(large ? "enc_conv3b" : "enc_conv3", 0);
  n.channels[kP4] = channels(large ? "enc_conv4b" : "enc_conv4", 0);
  n.channels[kE5] = channels("enc_conv5b", 0);
  n.channels[kD4] = channels("dec_conv4b", 0);
  n.channels[kD3] = channels("dec_conv3b", 0);
  n.channels[kOut] = 3;
  size_t slots[4] = {};
  const int most = std::clamp(tile.w * tile.h / 8, 16'384, kWindowPixels);
  for (int g = 0; g < kGroupCount; g++) {
    const Group& group = kGroups[g];
    // Coarser layers have fewer pixels to the same window, and more channels.
    // The coarsest see too far to be cut.
    const int finest = group.finest();
    const Size s = finest == 4 ? tile : window_for(tile, most << finest, group.margin());
    n.window[g] = s;
    for (size_t i = 0; i < group.in.size(); i++) slots[i] = std::max(slots[i], n.bytes(group.in[i], s));
    slots[3] = std::max(slots[3], n.bytes(group.out, s));
  }
  n.weight = most * (large ? 2 : 1);
  // The networks of a moving picture stay for its next frame. Past the limit
  // their memory goes first, once nothing on the GPU uses it.
  int total = n.weight;
  for (auto& other : nets) total += other->weight;
  if (total > kHeldPixels && !nets.empty()) {
    wait();
    while (total > kHeldPixels && !nets.empty()) {
      total -= nets.front()->weight;
      nets.erase(nets.begin());
    }
  }
  for (int i = 0; i < 4; i++) if (!reserve(slot[i], slots[i])) return false;

  MPSGraphDevice* target = [MPSGraphDevice deviceWithMTLDevice:queue.device];
  MPSGraphCompilationDescriptor* options = [MPSGraphCompilationDescriptor new];
  options.optimizationLevel = MPSGraphOptimizationLevel0;  // All on the GPU.
  for (int g = 0; g < kGroupCount; g++) {
    const Group& group = kGroups[g];
    MPSGraph* graph = [MPSGraph new];
    auto shape = [&](Name i) { return n.shape(i, n.window[g]); };
    NSMutableArray* in = [NSMutableArray new];
    NSMutableDictionary* types = [NSMutableDictionary new];
    for (Name i : group.in) {
      MPSGraphTensor* t = [graph placeholderWithShape:shape(i) dataType:MPSDataTypeFloat16 name:nil];
      [in addObject:t];
      types[t] = [[MPSGraphShapedType alloc] initWithShape:shape(i) dataType:MPSDataTypeFloat16];
    }
    Builder builder{graph, w};
    MPSGraphTensor* out = builder.group(g, in, large);
    n.graphs[g] = [graph compileWithDevice:target feeds:types targetTensors:@[out] targetOperations:nil compilationDescriptor:options];
    if (!n.graphs[g]) { fail(kUnknown, "could not compile the denoiser"); return false; }
    for (MPSGraphTensor* t in n.graphs[g].feedTensors) {
      const NSUInteger i = [in indexOfObject:t];
      if (i == NSNotFound) { fail(kUnknown, "unexpected denoiser input"); return false; }
      n.order[g].push_back(i);
    }
  }
  nets.push_back(std::move(made));
  return true;
}

struct Span { int at, from, to; };  // A window's start, and the part of it to keep.

std::vector<Span> spans(int total, int size, int margin) {
  std::vector<Span> out;
  if (size >= total) return {{0, 0, total}};
  for (int y = 0;; y += size - 2 * margin) {
    const int at = std::min(y, total - size);
    const bool last = at + size >= total;
    const int from = out.empty() ? 0 : out.back().to;
    out.push_back({at, from, last ? total : at + size - margin});
    if (last) return out;
  }
}

bool overlaps(const Image& a, const Image& b) {
  if (!a.buffer || a.buffer != b.buffer) return false;
  auto end = [](const Image& i) { return i.offset + (i.h - 1) * i.row + (i.w - 1) * i.pixel + 12; };
  return a.offset < end(b) && b.offset < end(a);
}

void Device::run(const Image& color, const Image& albedo, const Image& normal, const Image& output,
                 int model, int kind, float fixed, Monitor monitor, void* user) {
  if (monitor && !monitor(user, 0)) return fail(kCancelled, "execution was cancelled");
  const int w = output.w, h = output.h;
  const int full_w = up16(w), full_h = up16(h);
  // Past this size a picture is cut into tiles that overlap by what the
  // network sees, like OIDN's.
  const int overlap = model & 1 ? 128 : 96;
  Size tile{full_w, full_h};
  while (size_t(tile.w) * tile.h > kTilePixels) {
    int& longer = tile.w >= tile.h ? tile.w : tile.h;
    const int total = tile.w >= tile.h ? full_w : full_h;
    int parts = 2;
    auto part = [&] { return std::min(total, up16((total + 2 * overlap * (parts - 1) + parts - 1) / parts)); };
    while (part() >= longer && part() > 4 * overlap) parts++;
    if (part() >= longer) break;
    longer = part();
  }
  if (!prepare(model, tile)) return;
  const Net& n = *nets.back();
  if (!place(n)) return;
  auto held_in = [&](Name i) { return places[i].lent ? lent : whole; };

  const int bins_w = (w + 15) / 16, bins_h = (h + 15) / 16, bin_count = bins_w * bins_h;
  const int reduce_groups = std::min((bin_count + 1023) / 1024, 1024);
  if (!scale) scale = [queue.device newBufferWithLength:16 options:MTLResourceStorageModePrivate];
  const bool hdr = kind == 0 || kind == 3;
  if (hdr && !(reserve(bins, bin_count * 4) && reserve(sums, 4096) && reserve(counts, 4096))) return;
  // Written over while windows still read it: keep the input as prepared.
  const bool in_place = overlaps(color, output) || overlaps(albedo, output) || overlaps(normal, output);
  const int channels = n.channels[kIn];
  if (in_place && !reserve(held, size_t(full_w) * full_h * channels * 2)) return;

  MPSCommandBuffer* commands = [MPSCommandBuffer commandBufferFromCommandQueue:queue];
  commands.label = @"Studio denoiser";
  // Scratch that MPS makes for a command buffer goes with it.
  MPSSetHeapCacheDuration(commands, 0);
  auto encode = [&](id<MTLComputePipelineState> pipeline) {
    id<MTLComputeCommandEncoder> e = [commands computeCommandEncoder];
    [e setComputePipelineState:pipeline];
    return e;
  };
  Params p{};
  p.width = w;
  p.height = h;
  p.channels = channels;
  p.kind = kind;
  const Image* images[4] = {&color, &albedo, &normal, &output};
  for (int i = 0; i < 4; i++) {
    p.strides[i][0] = int32_t(images[i]->offset / 4);
    p.strides[i][1] = int32_t(images[i]->pixel / 4);
    p.strides[i][2] = int32_t(images[i]->row / 4);
  }
  if (hdr && !std::isnan(fixed)) {
    id<MTLBuffer> value = [queue.device newBufferWithBytes:&fixed length:4 options:MTLResourceStorageModeShared];
    id<MTLBlitCommandEncoder> blit = [commands blitCommandEncoder];
    [blit copyFromBuffer:value sourceOffset:0 toBuffer:scale destinationOffset:0 size:4];
    [blit endEncoding];
  } else if (hdr) {
    auto e = encode(kernels->bins);
    [e setBuffer:color.buffer offset:0 atIndex:0];
    [e setBuffer:bins offset:0 atIndex:1];
    [e setBytes:&p length:sizeof p atIndex:2];
    [e setThreadgroupMemoryLength:1024 atIndex:0];
    [e dispatchThreadgroups:MTLSizeMake(bins_w, bins_h, 1) threadsPerThreadgroup:MTLSizeMake(16, 16, 1)];
    [e endEncoding];
    e = encode(kernels->reduce);
    [e setBuffer:bins offset:0 atIndex:0];
    [e setBuffer:sums offset:0 atIndex:1];
    [e setBuffer:counts offset:0 atIndex:2];
    [e setBytes:&bin_count length:4 atIndex:3];
    for (int i = 0; i < 2; i++) [e setThreadgroupMemoryLength:4096 atIndex:i];
    [e dispatchThreadgroups:MTLSizeMake(reduce_groups, 1, 1) threadsPerThreadgroup:MTLSizeMake(1024, 1, 1)];
    [e endEncoding];
    e = encode(kernels->fold);
    [e setBuffer:sums offset:0 atIndex:0];
    [e setBuffer:counts offset:0 atIndex:1];
    [e setBuffer:scale offset:0 atIndex:2];
    [e setBytes:&reduce_groups length:4 atIndex:3];
    for (int i = 0; i < 2; i++) [e setThreadgroupMemoryLength:4096 atIndex:i];
    [e dispatchThreadgroups:MTLSizeMake(1, 1, 1) threadsPerThreadgroup:MTLSizeMake(1024, 1, 1)];
    [e endEncoding];
  }
  auto prepare_input = [&](id<MTLBuffer> to, int x, int y, Size size) {
    p.x = x;
    p.y = y;
    p.row = size.w * channels;
    auto e = encode(kernels->prepare);
    [e setBuffer:color.buffer offset:0 atIndex:0];
    [e setBuffer:(albedo.buffer ?: color.buffer) offset:0 atIndex:1];
    [e setBuffer:(normal.buffer ?: color.buffer) offset:0 atIndex:2];
    [e setBuffer:to offset:0 atIndex:3];
    [e setBytes:&p length:sizeof p atIndex:4];
    [e setBuffer:scale offset:0 atIndex:5];
    [e dispatchThreads:MTLSizeMake(size.w, size.h, 1) threadsPerThreadgroup:MTLSizeMake(32, 1, 1)];
    [e endEncoding];
  };
  auto copy = [&](id<MTLBuffer> from, uint32_t offset, uint32_t row, id<MTLBuffer> to, uint32_t to_offset, uint32_t to_row, int values, int rows) {
    const uint32_t at[4] = {offset, row, to_offset, to_row};
    auto e = encode(kernels->copy);
    [e setBuffer:from offset:0 atIndex:0];
    [e setBuffer:to offset:0 atIndex:1];
    [e setBytes:at length:sizeof at atIndex:2];
    [e dispatchThreads:MTLSizeMake(values, rows, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
    [e endEncoding];
  };
  if (in_place) prepare_input(held, 0, 0, {full_w, full_h});

  const auto across = spans(full_w, tile.w, overlap), down = spans(full_h, tile.h, overlap);
  double done = 0;
  for (const Span& ty : down) for (const Span& tx : across) for (int g = 0; g < kGroupCount; g++) @autoreleasepool {
    const Group& group = kGroups[g];
    const Size s = n.window[g];
    auto data = [&](id<MTLBuffer> b, Name i) { return [[MPSGraphTensorData alloc] initWithMTLBuffer:b shape:n.shape(i, s) dataType:MPSDataTypeFloat16]; };
    NSMutableArray* feeds = [NSMutableArray new];
    for (size_t i : n.order[g]) [feeds addObject:data(slot[i], group.in[i])];
    NSArray* results = @[data(slot[3], group.out)];
    for (const Span& wy : spans(tile.h, s.h, group.margin())) for (const Span& wx : spans(tile.w, s.w, group.margin())) @autoreleasepool {
      if (group.out == kOut && (ty.at + wy.to <= ty.from || ty.at + wy.from >= ty.to || tx.at + wx.to <= tx.from || tx.at + wx.from >= tx.to)) continue;
      for (size_t i = 0; i < group.in.size(); i++) {
        const Name name = group.in[i];
        const int l = kLevel[name], c = n.channels[name];
        if (name != kIn) {
          const uint32_t row = (tile.w >> l) * c;
          copy(held_in(name), uint32_t(places[name].at / 2) + (wy.at >> l) * row + (wx.at >> l) * c, row, slot[i], 0, (s.w >> l) * c, (s.w >> l) * c, s.h >> l);
        } else if (in_place) {
          const uint32_t row = full_w * c;
          copy(held, (ty.at + wy.at) * row + (tx.at + wx.at) * c, row, slot[i], 0, s.w * c, s.w * c, s.h);
        } else {
          prepare_input(slot[i], tx.at + wx.at, ty.at + wy.at, s);
        }
      }
      [n.graphs[g] encodeToCommandBuffer:commands inputsArray:feeds resultsArray:results executionDescriptor:nil];
      if (group.out != kOut) {
        const int l = kLevel[group.out], c = n.channels[group.out];
        const uint32_t row = (tile.w >> l) * c, small = (s.w >> l) * c;
        copy(slot[3], ((wy.from - wy.at) >> l) * small + ((wx.from - wx.at) >> l) * c, small,
             held_in(group.out), uint32_t(places[group.out].at / 2) + (wy.from >> l) * row + (wx.from >> l) * c, row, ((wx.to - wx.from) >> l) * c, (wy.to - wy.from) >> l);
        continue;
      }
      // The part of the window that is this tile's to write.
      const int x0 = std::max(tx.at + wx.from, tx.from), x1 = std::min({tx.at + wx.to, tx.to, w});
      const int y0 = std::max(ty.at + wy.from, ty.from), y1 = std::min({ty.at + wy.to, ty.to, h});
      if (x1 <= x0 || y1 <= y0) continue;
      p.x = tx.at + wx.at;
      p.y = ty.at + wy.at;
      p.skip_x = x0 - p.x;
      p.skip_y = y0 - p.y;
      p.row = s.w * 3;
      auto e = encode(kernels->finish);
      [e setBuffer:slot[3] offset:0 atIndex:0];
      [e setBuffer:output.buffer offset:0 atIndex:1];
      [e setBytes:&p length:sizeof p atIndex:2];
      [e setBuffer:scale offset:0 atIndex:3];
      [e dispatchThreads:MTLSizeMake(x1 - x0, y1 - y0, 1) threadsPerThreadgroup:MTLSizeMake(32, 1, 1)];
      [e endEncoding];
    }
    if (monitor) {
      // Stop between groups of layers, as OIDN stops between layers.
      id<MTLCommandBuffer> part = commands.rootCommandBuffer;
      [commands commitAndContinue];
      [part waitUntilCompleted];
      done += 1. / (kGroupCount * across.size() * down.size());
      if (!monitor(user, std::min(done, 1.))) {
        last = commands.rootCommandBuffer;
        [commands commit];
        return fail(kCancelled, "execution was cancelled");
      }
    }
  }
  last = commands.rootCommandBuffer;
  [commands commit];
}

struct Filter {
  Device* device;
  OidnRef oidn = nullptr;
  Image color, albedo, normal, output;
  bool lightmap = false, hdr = false, clean = false, ready = false;
  int quality = 6;
  float scale = std::numeric_limits<float>::quiet_NaN();
  Monitor monitor = nullptr;
  void* user = nullptr;
  Image* image(const char* name) {
    if (!strcmp(name, "color")) return &color;
    if (!strcmp(name, "albedo")) return &albedo;
    if (!strcmp(name, "normal")) return &normal;
    return strcmp(name, "output") ? nullptr : &output;
  }
  // The network and how to read its input, or -1.
  int model(int& kind) const {
    const int large = quality >= 6;
    if (lightmap) { kind = 3; return color.buffer && !albedo.buffer && !normal.buffer ? kLightmap : -1; }
    if (color.buffer) {
      kind = 0;
      if (!hdr || !clean || !albedo.buffer || !normal.buffer) return -1;
      return quality < 5 ? kBeautySmall : kBeauty + large;
    }
    if (albedo.buffer && normal.buffer) return -1;
    kind = albedo.buffer ? 1 : 2;
    return albedo.buffer ? kAlbedo + large : normal.buffer ? kNormal + large : -1;
  }
};

}  // namespace

extern "C" {

/// `force_oidn`: leave the work to OIDN, to compare the two.
void* studioNewDenoiseDevice(void* const* queue, bool force_oidn) {
  @autoreleasepool {
    auto d = new Device;
    d->queue = (__bridge id<MTLCommandQueue>)*queue;
    bool own = !force_oidn && [d->queue.device supportsFamily:MTLGPUFamilyApple7];
    for (int i = 0; own && i < kModels; i++) own = i == kUnused || weights(i) != nullptr;
    if (own) d->kernels = kernels(d->queue.device);
    if (!d->kernels) {
      d->oidn = oidnNewMetalDevice(queue, 1);
      if (!d->oidn) { delete d; return nullptr; }
      oidnCommitDevice(d->oidn);
    }
    return d;
  }
}
bool studioDenoiseIsOwn(void* device) { return !static_cast<Device*>(device)->oidn; }
void studioReleaseDenoiseDevice(void* device) {
  @autoreleasepool {
    auto d = static_cast<Device*>(device);
    if (d->oidn) oidnReleaseDevice(d->oidn);
    d->release_idle();
    delete d;
  }
}
/// Let go of everything that the next picture can make again.
void studioReleaseDenoiseIdle(void* device) { @autoreleasepool { static_cast<Device*>(device)->release_idle(); } }
/// Lets the pictures from here on use this Metal buffer's memory, until null.
void studioLendDenoiseMemory(void* device, void* metal) {
  auto d = static_cast<Device*>(device);
  d->lent = (__bridge id<MTLBuffer>)metal;
}
/// Memory of at least `bytes` that a picture needs only while it is denoised,
/// to use until the next one is. Null where OIDN does the work.
void* studioDenoiseScratch(void* device, size_t bytes) {
  @autoreleasepool {
    auto d = static_cast<Device*>(device);
    if (d->oidn) return nullptr;
    d->wait();
    return d->reserve(d->whole, bytes) ? (__bridge void*)d->whole : nullptr;
  }
}
int studioGetDenoiseError(void* device, const char** message) {
  auto d = static_cast<Device*>(device);
  if (d->oidn) return oidnGetDeviceError(d->oidn, message);
  const int code = d->error;
  d->error = 0;
  d->reported = std::move(d->message);
  d->message.clear();
  if (message) *message = code ? d->reported.c_str() : nullptr;
  return code;
}
void studioSyncDenoise(void* device) {
  @autoreleasepool { auto d = static_cast<Device*>(device); if (d->oidn) oidnSyncDevice(d->oidn); else d->wait(); }
}
void* studioNewDenoiseBuffer(void* device, void* metal) {
  auto d = static_cast<Device*>(device);
  auto b = new Buffer;
  b->metal = (__bridge id<MTLBuffer>)metal;
  if (d->oidn && !(b->oidn = oidnNewSharedBufferFromMetal(d->oidn, metal))) { delete b; return nullptr; }
  return b;
}
void studioReleaseDenoiseBuffer(void* buffer) {
  auto b = static_cast<Buffer*>(buffer);
  if (b->oidn) oidnReleaseBuffer(b->oidn);
  delete b;
}
/// `lightmap`: for light on a surface, without guides. Otherwise for pictures.
void* studioNewDenoiseFilter(void* device, bool lightmap) {
  auto d = static_cast<Device*>(device);
  auto f = new Filter;
  f->device = d;
  f->lightmap = lightmap;
  if (d->oidn && !(f->oidn = oidnNewFilter(d->oidn, lightmap ? "RTLightmap" : "RT"))) { delete f; return nullptr; }
  return f;
}
void studioReleaseDenoiseFilter(void* filter) {
  auto f = static_cast<Filter*>(filter);
  if (f->oidn) oidnReleaseFilter(f->oidn);
  delete f;
}
/// Three floats a pixel. Offsets and strides in bytes.
void studioSetDenoiseImage(void* filter, const char* name, void* buffer, size_t w, size_t h, size_t offset, size_t pixel, size_t row) {
  auto f = static_cast<Filter*>(filter);
  auto b = static_cast<Buffer*>(buffer);
  if (f->oidn) return oidnSetFilterImage(f->oidn, name, b->oidn, 3, w, h, offset, pixel, row);
  if (Image* i = f->image(name)) *i = {b->metal, int(w), int(h), offset, pixel, row};
  f->ready = false;
}
void studioUnsetDenoiseImage(void* filter, const char* name) {
  auto f = static_cast<Filter*>(filter);
  if (f->oidn) return oidnUnsetFilterImage(f->oidn, name);
  if (Image* i = f->image(name)) *i = {};
  f->ready = false;
}
/// `input_scale`: NaN works out the exposure from the picture.
/// `max_memory_mb`: only OIDN needs to be told; below 0 has no limit.
void studioCommitDenoise(void* filter, bool hdr, bool clean_aux, int quality, float input_scale, int max_memory_mb) {
  auto f = static_cast<Filter*>(filter);
  if (f->oidn) {
    if (hdr && !f->lightmap) {
      oidnSetFilterBool(f->oidn, "hdr", true);
      oidnSetFilterBool(f->oidn, "cleanAux", clean_aux);
      oidnSetFilterFloat(f->oidn, "inputScale", input_scale);
    }
    oidnSetFilterInt(f->oidn, "quality", quality);
    if (max_memory_mb >= 0) oidnSetFilterInt(f->oidn, "maxMemoryMB", max_memory_mb);
    return oidnCommitFilter(f->oidn);
  }
  f->hdr = hdr;
  f->clean = clean_aux;
  f->quality = quality;
  f->scale = input_scale;
  int kind;
  auto fits = [&](const Image& i) {
    return !i.buffer || (i.w == f->output.w && i.h == f->output.h && i.w > 0 && i.h > 0 && i.w <= 16384 && i.h <= 16384
      && !(i.offset % 4 | i.pixel % 4 | i.row % 4) && i.pixel >= 12 && i.offset / 4 <= INT32_MAX
      && i.offset + (i.h - 1) * i.row + (i.w - 1) * i.pixel + 12 <= i.buffer.length);
  };
  f->ready = f->output.buffer && f->model(kind) >= 0 && fits(f->output) && fits(f->color) && fits(f->albedo) && fits(f->normal);
  if (!f->ready) f->device->fail(kInvalid, "unsupported denoiser input");
}
void studioSetDenoiseMonitor(void* filter, Monitor monitor, void* user) {
  auto f = static_cast<Filter*>(filter);
  if (f->oidn) return oidnSetFilterProgressMonitorFunction(f->oidn, monitor, user);
  f->monitor = monitor;
  f->user = user;
}
/// Runs after what is already on the queue, and before what follows.
void studioExecuteDenoise(void* filter) {
  auto f = static_cast<Filter*>(filter);
  if (f->oidn) return oidnExecuteFilterAsync(f->oidn);
  if (!f->ready) return f->device->fail(kInvalid, "changes to the filter are not committed");
  @autoreleasepool {
    int kind = 0;
    const int model = f->model(kind);
    const Image& first = kind == 1 ? f->albedo : kind == 2 ? f->normal : f->color;
    static const Image none{};
    f->device->run(first, kind ? none : f->albedo, kind ? none : f->normal, f->output, model, kind, f->scale, f->monitor, f->user);
  }
}

}
