struct Screen {
    size: vec4<f32>,
};

@group(0) @binding(0) var<uniform> screen: Screen;

struct Instance {
    @location(0) rect: vec4<f32>,
    @location(1) color: vec4<f32>,
    @location(2) params: vec4<f32>,
    @location(3) border_color: vec4<f32>,
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) params: vec4<f32>,
    @location(2) border_color: vec4<f32>,
    @location(3) local: vec2<f32>,
    @location(4) size: vec2<f32>,
};

fn corner(vi: u32) -> vec2<f32> {
    var pts = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );
    return pts[vi];
}

@vertex
fn vs(@builtin(vertex_index) vi: u32, inst: Instance) -> VsOut {
    let c = corner(vi);
    let p = inst.rect.xy + c * inst.rect.zw;
    var result: VsOut;
    result.pos = vec4<f32>(p.x / screen.size.x * 2.0 - 1.0, 1.0 - p.y / screen.size.y * 2.0, 0.0, 1.0);
    result.color = inst.color;
    result.params = inst.params;
    result.border_color = inst.border_color;
    result.local = c * inst.rect.zw;
    result.size = inst.rect.zw;
    return result;
}

@fragment
fn fs(v: VsOut) -> @location(0) vec4<f32> {
    let half_size = v.size * 0.5;
    let radius = clamp(v.params.x, 0.0, min(v.size.x, v.size.y) * 0.5);
    let q = abs(v.local - half_size) - (half_size - vec2<f32>(radius, radius));
    let d = length(max(q, vec2<f32>(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - radius;
    // params.z = 1 disables edge antialiasing. Used for adjacent fills such
    // as text selection, where feathered edges would leave visible seams.
    let soft = 1.0 - smoothstep(-0.6, 0.6, d);
    let outer = select(soft, step(d, 0.0), v.params.z > 0.5);

    var rgb = v.color.rgb;
    var alpha = v.color.a;
    let border = v.params.y;
    if (border > 0.0) {
        let inner = 1.0 - smoothstep(-0.6, 0.6, d + border);
        rgb = mix(v.border_color.rgb, v.color.rgb, inner);
        alpha = mix(v.border_color.a, v.color.a, inner);
    }
    return vec4<f32>(rgb, alpha * outer);
}
