struct Params { w: u32, h: u32, effect: u32, pad: u32 }

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var<storage, read> src: array<u32>;
@group(0) @binding(2) var<storage, read_write> dst: array<u32>;

fn px(x: i32, y: i32) -> vec4<f32> {
    let cx = u32(clamp(x, 0, i32(p.w) - 1));
    let cy = u32(clamp(y, 0, i32(p.h) - 1));
    return unpack4x8unorm(src[cy * p.w + cx]);
}

fn luma(c: vec3<f32>) -> f32 { return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722)); }

// Golden-angle disc with Gaussian weights. `bright` keeps only the highlights (for glow).
fn disc(x: i32, y: i32, radius: f32, bright: bool) -> vec3<f32> {
    var sum = vec3<f32>(0.0);
    var total = 0.0;
    for (var i = 0; i < 96; i++) {
        let t = sqrt((f32(i) + 0.5) / 96.0);
        let a = f32(i) * 2.399963;
        let s = px(x + i32(round(cos(a) * t * radius)), y + i32(round(sin(a) * t * radius)));
        let g = exp(-2.5 * t * t);
        var c = s.rgb * s.a;
        if (bright) {
            c = c * smoothstep(0.55, 0.95, luma(s.rgb));
            total += g;
        } else {
            total += g * s.a;
        }
        sum += c * g;
    }
    return sum / max(total, 0.0001);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= p.w || id.y >= p.h) { return; }
    let x = i32(id.x);
    let y = i32(id.y);
    let long = max(p.w, p.h);
    var c = px(x, y);
    switch p.effect {
        case 1u: { c = vec4<f32>(vec3<f32>(luma(c.rgb)), c.a); }
        case 2u: {
            let l = luma(c.rgb);
            c = vec4<f32>(l * 1.08 + 0.05, l * 0.95 + 0.02, l * 0.74, c.a);
        }
        case 3u: { c = vec4<f32>(1.0 - c.rgb, c.a); }
        case 4u: { c = vec4<f32>(round(c.rgb * 4.0) / 4.0, c.a); }
        case 5u: {
            let cell = max(long / 900u, 1u);
            var n = (id.x / cell) * 374761393u ^ (id.y / cell) * 668265263u;
            n = (n ^ (n >> 13u)) * 1274126177u;
            c = vec4<f32>(c.rgb + (f32(n >> 24u) / 255.0 - 0.5) * 0.18, c.a);
        }
        case 6u: {
            let b = i32(max(long / 96u, 2u));
            c = px((x / b) * b + b / 2, (y / b) * b + b / 2);
        }
        case 7u: { c = vec4<f32>(disc(x, y, f32(long) / 90.0, false), c.a); }
        case 8u: {
            let g = disc(x, y, f32(long) / 40.0, true) * 1.4;
            c = vec4<f32>(1.0 - (1.0 - c.rgb) * (1.0 - clamp(g, vec3<f32>(0.0), vec3<f32>(1.0))), c.a);
        }
        case 9u: {
            let off = (vec2<f32>(f32(x), f32(y)) - vec2<f32>(f32(p.w), f32(p.h)) * 0.5) * 0.012;
            let o = vec2<i32>(round(off));
            c = vec4<f32>(px(x + o.x, y + o.y).r, c.g, px(x - o.x, y - o.y).b, c.a);
        }
        default: {}
    }
    dst[id.y * p.w + id.x] = pack4x8unorm(clamp(c, vec4<f32>(0.0), vec4<f32>(1.0)));
}
