// Frosted-glass material for the session history popover.
//
// The backdrop texture contains a quarter/eighth-resolution Gaussian blur,
// so this shader only applies the material: grading, tint, rim highlight and
// border. The layer replaces the region instead of alpha-blending over it,
// otherwise the sharp scene behind the popover would remain legible.

struct Screen {
    size: vec4<f32>,
};

struct Material {
    // x = saturation, y = brightness, z = contrast, w = highlight opacity
    grading: vec4<f32>,
    // x = dark-material lift
    extras: vec4<f32>,
};

@group(0) @binding(0) var<uniform> screen: Screen;
@group(0) @binding(1) var backdrop: texture_2d<f32>;
@group(0) @binding(2) var backdrop_sampler: sampler;
@group(0) @binding(3) var<uniform> material: Material;

struct Instance {
    @location(0) rect: vec4<f32>,
    // rgb = panel tint, a = how much of the blurred backdrop survives
    @location(1) tint: vec4<f32>,
    // x = corner radius, y = border width, z = tint opacity, w = glass marker
    @location(2) params: vec4<f32>,
    // rgb = border colour, a = border opacity
    @location(3) border: vec4<f32>,
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) tint: vec4<f32>,
    @location(3) params: vec4<f32>,
    @location(4) border: vec4<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32, inst: Instance) -> VsOut {
    let corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0)
    );
    let c = corners[vi];
    let p = inst.rect.xy + c * inst.rect.zw;
    var out: VsOut;
    out.pos = vec4<f32>(p.x / screen.size.x * 2.0 - 1.0,
        1.0 - p.y / screen.size.y * 2.0, 0.0, 1.0);
    out.local = c * inst.rect.zw;
    out.size = inst.rect.zw;
    out.tint = inst.tint;
    out.params = inst.params;
    out.border = inst.border;
    return out;
}

fn rounded_distance(p: vec2<f32>, size: vec2<f32>, radius: f32) -> f32 {
    let half_size = size * 0.5;
    let q = abs(p - half_size) - (half_size - vec2<f32>(radius));
    return length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - radius;
}

// Interleaved gradient noise: a low-discrepancy dither with no visible
// structure. A sin-based hash leaves faint diagonal/vertical patterns of its
// own, which is exactly what we are trying to remove.
fn ign(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715))));
}

@fragment
fn fs(v: VsOut) -> @location(0) vec4<f32> {
    let uv = v.pos.xy / screen.size.xy;
    // The backdrop is blurred at 1/8 resolution, so a 3x3 tent re-sample turns
    // the linear upsample into a smooth gradient instead of visible blocks.
    let texel = vec2<f32>(1.0) / (screen.size.xy * 0.125);
    var blur = textureSample(backdrop, backdrop_sampler, uv) * 4.0;
    blur += textureSample(backdrop, backdrop_sampler, uv + vec2<f32>(texel.x, 0.0)) * 2.0;
    blur += textureSample(backdrop, backdrop_sampler, uv - vec2<f32>(texel.x, 0.0)) * 2.0;
    blur += textureSample(backdrop, backdrop_sampler, uv + vec2<f32>(0.0, texel.y)) * 2.0;
    blur += textureSample(backdrop, backdrop_sampler, uv - vec2<f32>(0.0, texel.y)) * 2.0;
    blur += textureSample(backdrop, backdrop_sampler, uv + texel);
    blur += textureSample(backdrop, backdrop_sampler, uv - texel);
    blur += textureSample(backdrop, backdrop_sampler, uv + vec2<f32>(texel.x, -texel.y));
    blur += textureSample(backdrop, backdrop_sampler, uv + vec2<f32>(-texel.x, texel.y));
    blur /= 16.0;

    // saturation / brightness / contrast grading of the blurred backdrop.
    let luminance = dot(blur.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    var rgb = mix(vec3<f32>(luminance), blur.rgb, material.grading.x);
    rgb = (rgb - vec3<f32>(0.5)) * material.grading.z + vec3<f32>(0.5);
    rgb = max(rgb * material.grading.y, vec3<f32>(0.0));

    // Vibrancy: the panel colour is the base surface and the blurred backdrop
    // is screen-blended on top (PlusL). Mixing the other way round flattens
    // the backdrop into a uniform grey and loses the glow.
    let base = v.tint.rgb * clamp(v.tint.a, 0.0, 1.0);
    let glow_src = mix(rgb, v.tint.rgb, clamp(v.params.z, 0.0, 1.0));
    // A slight cool cast keeps the glow reading as macOS vibrancy instead of
    // a copy of whatever colours happen to sit behind the popover.
    let glow = glow_src * clamp(material.extras.x, 0.0, 1.0) * vec3<f32>(0.94, 0.99, 1.08);
    rgb = vec3<f32>(1.0) - (vec3<f32>(1.0) - base) * (vec3<f32>(1.0) - glow);

    let d = rounded_distance(v.local, v.size, v.params.x);
    let coverage = 1.0 - smoothstep(-0.75, 0.75, d);

    // Inner rim highlight, slightly stronger along the top edge.
    let border_w = max(v.params.y, 1.0);
    let rim = 1.0 - smoothstep(0.0, border_w, abs(d));
    let top_bias = 1.0 - clamp(v.local.y / max(v.size.y, 1.0), 0.0, 1.0);
    rgb += vec3<f32>(1.0) * rim * material.grading.w * (0.55 + 0.45 * top_bias);

    let border_strength = rim * clamp(v.border.a, 0.0, 1.0);
    rgb = mix(rgb, v.border.rgb, border_strength);

    // Triangular dither at one 8-bit step hides contour banding in the very
    // low-contrast gradient this material produces over dark content.
    let n1 = ign(v.pos.xy);
    let n2 = ign(v.pos.xy + vec2<f32>(37.0, 17.0));
    let dither = (n1 + n2 - 1.0) * (1.0 / 255.0);
    rgb += vec3<f32>(dither);

    return vec4<f32>(rgb, coverage);
}
