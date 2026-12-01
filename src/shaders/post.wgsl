// Full-screen colour-grade pass. This is the piece that replaces WezTerm's
// built-in "brighten" look: it lifts mid-tones, adds a touch of saturation and
// contrast, and applies a gamma curve, all in display space.

struct Post {
    res: vec2<f32>,
    gamma: f32,
    contrast: f32,
    saturation: f32,
    brightness: f32,
};

@group(0) @binding(0) var<uniform> post: Post;
@group(0) @binding(1) var scene: texture_2d<f32>;
@group(0) @binding(2) var scene_sampler: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> VsOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = pos[vi];
    var result: VsOut;
    result.pos = vec4<f32>(p, 0.0, 1.0);
    result.uv = vec2<f32>((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    return result;
}

@fragment
fn fs(v: VsOut) -> @location(0) vec4<f32> {
    var c = textureSample(scene, scene_sampler, v.uv).rgb;

    c = c * post.brightness;

    let luma = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    c = mix(vec3<f32>(luma), c, post.saturation);

    c = (c - vec3<f32>(0.5)) * post.contrast + vec3<f32>(0.5);
    c = max(c, vec3<f32>(0.0));

    c = pow(c, vec3<f32>(1.0 / max(post.gamma, 0.01)));

    // A whisper of ordered-ish noise kills banding in the large flat areas.
    let n = fract(sin(dot(v.uv * post.res, vec2<f32>(12.9898, 78.233))) * 43758.5453);
    c = c + (n - 0.5) / 255.0;

    return vec4<f32>(clamp(c, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
