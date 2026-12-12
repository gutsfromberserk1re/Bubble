struct Params { w: u32, h: u32, effect: u32, strength: u32 }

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

fn sample_uv(q: vec2<f32>) -> vec4<f32> {
    return px(i32(floor(q.x * f32(p.w))), i32(floor(q.y * f32(p.h))));
}
fn lum_at(x: i32, y: i32) -> f32 { let s = px(x, y); return mix(1.0, luma(s.rgb), s.a); }
fn hash(a: u32, b: u32) -> f32 {
    var n = a * 374761393u + b * 668265263u + 1013904223u;
    n = (n ^ (n >> 13u)) * 1274126177u;
    return f32(n >> 8u) / 16777216.0;
}
fn noise(q: vec2<f32>) -> f32 {
    let i = vec2<u32>(q);
    let f = fract(q);
    let t = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash(i.x, i.y), hash(i.x + 1u, i.y), t.x), mix(hash(i.x, i.y + 1u), hash(i.x + 1u, i.y + 1u), t.x), t.y);
}
// Coverage of one rotated halftone screen; dot area follows the ink amount.
fn dot_screen(x: i32, y: i32, cell: f32, angle: f32, amount: f32) -> f32 {
    let cs = cos(angle);
    let sn = sin(angle);
    let q = vec2<f32>(f32(x) * cs + f32(y) * sn, f32(y) * cs - f32(x) * sn) / cell;
    let d = length(fract(q) - 0.5);
    let r = sqrt(clamp(amount, 0.0, 1.0)) * 0.72;
    return clamp((r - d) * cell + 0.5, 0.0, 1.0);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= p.w || id.y >= p.h) { return; }
    let x = i32(id.x);
    let y = i32(id.y);
    let long = max(p.w, p.h);
    let uv = (vec2<f32>(f32(x), f32(y)) + 0.5) / vec2<f32>(f32(p.w), f32(p.h));
    var c = px(x, y);
    // soft, medium, heavy
    var levels = array<f32, 3>(0.5, 1.0, 1.8);
    let k = levels[min(p.strength, 2u)];
    let original = c;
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
            let b = i32(max(u32(f32(long / 96u) * k), 2u));
            c = px((x / b) * b + b / 2, (y / b) * b + b / 2);
        }
        case 7u: { c = vec4<f32>(disc(x, y, f32(long) / 90.0 * k, false), c.a); }
        case 8u: {
            let g = disc(x, y, f32(long) / 40.0 * k, true) * 1.4 * k;
            c = vec4<f32>(1.0 - (1.0 - c.rgb) * (1.0 - clamp(g, vec3<f32>(0.0), vec3<f32>(1.0))), c.a);
        }
        case 9u: {
            let off = (vec2<f32>(f32(x), f32(y)) - vec2<f32>(f32(p.w), f32(p.h)) * 0.5) * 0.012 * k;
            let o = vec2<i32>(round(off));
            c = vec4<f32>(px(x + o.x, y + o.y).r, c.g, px(x - o.x, y - o.y).b, c.a);
        }
        // halation: red-orange bleed from the highlights
        case 10u: {
            let g = disc(x, y, f32(long) / 55.0, true);
            c = vec4<f32>(1.0 - (1.0 - c.rgb) * (1.0 - clamp(g * vec3<f32>(1.6, 0.45, 0.15), vec3<f32>(0.0), vec3<f32>(1.0))), c.a);
        }
        // CRT: curved tube, scanlines, phosphor triads
        case 11u: {
            var q = uv * 2.0 - 1.0;
            q *= 1.0 + 0.05 * k * vec2<f32>(q.y * q.y, q.x * q.x);
            let s = sample_uv(q * 0.5 + 0.5);
            let cell = max(f32(long) / 480.0, 1.0);
            let line = 0.72 + 0.28 * pow(sin(f32(y) / cell * 1.5708), 2.0);
            let amount = min(k, 1.5);
            var mask = vec3<f32>(0.78);
            mask[u32(f32(x) / cell) % 3u] = 1.2;
            let inside = select(0.0, 1.0, max(abs(q.x), abs(q.y)) <= 1.0);
            c = vec4<f32>(mix(s.rgb, s.rgb * mask * line, amount) * inside * (1.15 - 0.2 * dot(q, q)), s.a);
        }
        case 12u: {
            let q = (uv - 0.5) * 2.0;
            c = sample_uv(q * (1.0 - 0.45 * k + 0.315 * k * dot(q, q)) * 0.5 + 0.5);
        }
        case 13u: {
            let s = c.rgb * c.rgb * (3.0 - 2.0 * c.rgb);
            c = vec4<f32>(s.r * 1.05, s.g * 1.04, c.b * 0.7 + 0.15, c.a);
        }
        // datamosh (simulated): some macroblocks drag their neighbours' pixels along
        case 14u: {
            let b = max(long / 24u, 4u);
            let cell = vec2<u32>(id.x / b, id.y / b);
            let r = hash(cell.x, cell.y);
            if (r > 1.0 - 0.38 * k) {
                let dx = i32((hash(cell.y, cell.x + 7u) - 0.5) * f32(b) * 3.0);
                let sy = select(y, i32(cell.y * b) + i32(id.y % max(b / 6u, 1u)), r > 0.85);
                c = px(x + dx, sy);
            }
        }
        case 15u: {
            let d = i32(f32(long) / 70.0 * k);
            let r = px(x - d, y);
            let b = px(x + d, y);
            c = vec4<f32>(r.r, c.g, b.b, max(c.a, max(r.a, b.a)));
        }
        case 16u: {
            let n = noise(uv * 3.0);
            let edge = smoothstep(0.35, 1.0, (1.0 - uv.x) * 0.7 + n * 0.55);
            let burn = mix(vec3<f32>(1.0, 0.25, 0.02), vec3<f32>(1.0, 0.9, 0.55), smoothstep(0.6, 1.0, edge)) * edge;
            c = vec4<f32>(1.0 - (1.0 - c.rgb) * (1.0 - clamp(burn * k, vec3<f32>(0.0), vec3<f32>(1.0))), max(c.a, edge));
        }
        case 17u: {
            let band = u32(uv.y * 28.0);
            let r = hash(band, 11u);
            var dx = 0;
            if (r > 0.65) { dx = i32((hash(band, 23u) - 0.5) * f32(p.w) * 0.14 * k); }
            let d = i32(f32(long) / 120.0 * k);
            let m = px(x + dx, y);
            c = vec4<f32>(px(x + dx + d, y).r, m.g, px(x + dx - d, y).b, m.a);
        }
        case 18u: {
            let size = vec2<f32>(f32(p.w), f32(p.h));
            let q = (uv - 0.5) * size;
            var folds = array<f32, 3>(6.0, 8.0, 14.0);
            let seg = 6.2831853 / folds[min(p.strength, 2u)];
            var a = atan2(q.y, q.x);
            a = a - seg * floor(a / seg);
            a = abs(a - seg * 0.5);
            c = sample_uv(vec2<f32>(cos(a), sin(a)) * length(q) / size + 0.5);
        }
        // prism: spectral copies fanned out from the centre
        case 19u: {
            var sum = vec3<f32>(0.0);
            var wt = vec3<f32>(0.0);
            var al = 0.0;
            for (var i = 0; i < 9; i++) {
                let t = f32(i) / 8.0;
                let s = sample_uv((uv - 0.5) * (1.0 + (t - 0.5) * 0.09 * k) + 0.5);
                let k = max(vec3<f32>(1.0) - abs(vec3<f32>(t) - vec3<f32>(0.0, 0.5, 1.0)) * 2.0, vec3<f32>(0.0));
                sum += s.rgb * k;
                wt += k;
                al = max(al, s.a);
            }
            c = vec4<f32>(sum / wt, al);
        }
        case 21u: {
            let soft = disc(x, y, f32(long) / 70.0, false);
            let lift = 1.0 - (1.0 - c.rgb) * (1.0 - soft * min(0.65 * k, 1.0));
            c = vec4<f32>(mix(lift, lift * soft * 1.25, 0.35), c.a);
        }
        case 22u: {
            let v = clamp(c.g * 1.5 + c.r * 0.25 - c.b * 0.55, 0.0, 1.0);
            c = vec4<f32>(v, c.r * 0.55 + c.b * 0.2, c.b * 0.75 + c.r * 0.1, c.a);
        }
        case 23u: {
            let cell = max(u32(f32(long / 128u) * k), 4u);
            let m = px(i32(id.x / cell * cell + cell / 2u), i32(id.y / cell * cell + cell / 2u));
            var glyphs = array<u32, 9>(0u, 4096u, 65600u, 163153u, 15255086u, 13121101u, 15252014u, 13195790u, 11512810u);
            let g = glyphs[u32(clamp(luma(m.rgb) * 8.99, 0.0, 8.0))];
            let gx = (id.x % cell) * 5u / cell;
            let gy = (id.y % cell) * 5u / cell;
            let on = f32((g >> (gy * 5u + gx)) & 1u);
            c = vec4<f32>(mix(vec3<f32>(0.03), min(m.rgb * 1.35 + 0.12, vec3<f32>(1.0)), on), m.a);
        }
        // ink: Sobel outlines over three flat washes on paper
        case 24u: {
            let d = i32(max(long / 700u, 1u));
            let tl = lum_at(x - d, y - d); let tr = lum_at(x + d, y - d);
            let bl = lum_at(x - d, y + d); let br = lum_at(x + d, y + d);
            let gx = tr + br + 2.0 * lum_at(x + d, y) - tl - bl - 2.0 * lum_at(x - d, y);
            let gy = bl + br + 2.0 * lum_at(x, y + d) - tl - tr - 2.0 * lum_at(x, y - d);
            let line = smoothstep(0.15, 0.5, sqrt(gx * gx + gy * gy));
            let wash = floor(luma(c.rgb) * 3.0 + 0.6) / 3.0;
            c = vec4<f32>(mix(vec3<f32>(0.95, 0.93, 0.87) * (0.35 + 0.65 * wash), vec3<f32>(0.06), line), c.a);
        }
        // halftone: CMY dot screens at different angles
        case 25u: {
            let cell = max(f32(long) / 130.0 * k, 3.0);
            var ink = vec3<f32>(0.0);
            var angles = array<f32, 3>(0.26, 1.31, 0.0);
            for (var i = 0; i < 3; i++) {
                ink[i] = dot_screen(x, y, cell, angles[i], 1.0 - c[i]);
            }
            c = vec4<f32>(1.0 - ink, c.a);
        }
        case 26u: {
            let cell = max(f32(long) / 170.0 * k, 2.5);
            let ink = dot_screen(x, y, cell, 0.785, 1.0 - luma(c.rgb));
            let grain = (hash(id.x / 2u, id.y / 2u) - 0.5) * 0.1;
            c = vec4<f32>(mix(vec3<f32>(0.85, 0.82, 0.73), vec3<f32>(0.13, 0.12, 0.11), ink) + grain, c.a);
        }
        case 27u: {
            var l = dot(c.rgb, vec3<f32>(0.35, 0.55, 0.1));
            l = l * l * (3.0 - 2.0 * l);
            let cell = max(long / 1100u, 1u);
            l += (hash(id.x / cell, id.y / cell) - 0.5) * 0.11;
            let q = uv - 0.5;
            c = vec4<f32>(vec3<f32>(l) * vec3<f32>(1.02, 1.0, 0.97) * (1.0 - dot(q, q) * 0.5), c.a);
        }
        // CRT modulation: carrier interference rolling across the picture
        case 28u: {
            let wob = sin(uv.y * 90.0) * f32(p.w) * 0.004 * k + sin(uv.y * 13.0) * f32(p.w) * 0.006 * k;
            let m = px(x + i32(wob), y);
            let carrier = vec3<f32>(
                sin(uv.x * 420.0 + uv.y * 60.0),
                sin(uv.x * 420.0 + uv.y * 60.0 + 2.09),
                sin(uv.x * 420.0 + uv.y * 60.0 + 4.19));
            let hum = 0.9 + 0.1 * sin(uv.y * 25.0);
            c = vec4<f32>(m.rgb * (1.0 + 0.22 * k * carrier) * hum, m.a);
        }
        default: {}
    }
    // colour looks have no size to scale, so blend them weaker or push them further
    switch p.effect {
        case 1u, 2u, 3u, 4u, 5u, 10u, 13u, 22u, 24u, 27u: { c = mix(original, c, k); }
        default: {}
    }
    dst[id.y * p.w + id.x] = pack4x8unorm(clamp(c, vec4<f32>(0.0), vec4<f32>(1.0)));
}
