// Downsample + separable Gaussian blur used by the frosted-glass backdrop.
//
// Working at quarter resolution is what keeps terminal glyphs from turning
// into a visible raster/grid pattern: the downsample averages 4x4 source
// pixels before any kernel is applied, so the blur only ever sees smooth
// colour blobs.

struct BlurUniform {
    // xy = destination resolution, zw = source resolution
    size: vec4<f32>,
    // xy = blur axis, z = kernel radius in destination texels
    dir: vec4<f32>,
};

@group(0) @binding(0) var<uniform> blur: BlurUniform;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var source_sampler: sampler;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
};

@vertex
fn vs(@builtin(vertex_index) index: u32) -> VertexOut {
    let points = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0)
    );
    var out: VertexOut;
    out.position = vec4<f32>(points[index], 0.0, 1.0);
    return out;
}

/// Exact box downsample for an 8x footprint.
///
/// A bilinear tap already averages 2x2 source texels, so four taps at
/// (+-1, +-3) source pixels tile the whole 8x8 footprint with equal weight.
/// Sparse taps (or a centre-weighted stencil) leave gaps that alias vertical
/// terminal text into visible vertical stripes.
@fragment
fn fs_down(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = position.xy / blur.size.xy;
    let ratio = blur.size.zw / blur.size.xy;
    let texel = vec2<f32>(1.0) / blur.size.zw;
    // 1 source pixel and 3 source pixels out from the texel centre.
    let o1 = texel * (ratio * 0.125);
    let o3 = texel * (ratio * 0.375);
    var sum = vec4<f32>(0.0);
    for (var i = 0; i < 4; i += 1) {
        let ox = select(-o1.x, o1.x, (i & 1) == 1);
        let oy = select(-o1.y, o1.y, (i & 2) == 2);
        sum += textureSample(source, source_sampler, uv + vec2<f32>(ox, oy));
        let bx = select(-o3.x, o3.x, (i & 1) == 1);
        let by = select(-o3.y, o3.y, (i & 2) == 2);
        sum += textureSample(source, source_sampler, uv + vec2<f32>(bx, by));
    }
    return sum * 0.125;
}

/// One axis of the separable Gaussian. The uniform carries the axis so the
/// same pipeline serves both the horizontal and vertical pass.
@fragment
fn fs_blur(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = position.xy / blur.size.xy;
    let radius = max(blur.dir.z, 1.0);
    let step_uv = blur.dir.xy / blur.size.xy;
    let sigma = radius * 0.5;
    let two_sigma_sq = 2.0 * sigma * sigma;
    var sum = vec4<f32>(0.0);
    var weight_sum = 0.0;
    // Fixed 17-tap loop; taps outside the radius are given zero weight.
    for (var tap = -8; tap <= 8; tap += 1) {
        let t = f32(tap) * radius / 8.0;
        let weight = exp(-(t * t) / two_sigma_sq);
        sum += textureSample(source, source_sampler, uv + step_uv * t) * weight;
        weight_sum += weight;
    }
    return sum / max(weight_sum, 0.0001);
}

