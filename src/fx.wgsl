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
    for (var i = 0; i < 64; i++) {
        let t = sqrt((f32(i) + 0.5) / 64.0);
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

fn sobel(x: i32, y: i32, d: i32) -> f32 {
    let tl = lum_at(x - d, y - d); let tr = lum_at(x + d, y - d);
    let bl = lum_at(x - d, y + d); let br = lum_at(x + d, y + d);
    let gx = tr + br + 2.0 * lum_at(x + d, y) - tl - bl - 2.0 * lum_at(x - d, y);
    let gy = bl + br + 2.0 * lum_at(x, y + d) - tl - tr - 2.0 * lum_at(x, y - d);
    return sqrt(gx * gx + gy * gy);
}
fn bilin(q: vec2<f32>) -> vec4<f32> {
    let size = vec2<f32>(f32(p.w), f32(p.h));
    let f = q * size - 0.5;
    let i = vec2<i32>(floor(f));
    let t = f - floor(f);
    return mix(mix(px(i.x, i.y), px(i.x + 1, i.y), t.x), mix(px(i.x, i.y + 1), px(i.x + 1, i.y + 1), t.x), t.y);
}
fn ramp3(t: f32, a: vec3<f32>, b: vec3<f32>, c: vec3<f32>) -> vec3<f32> {
    let u = clamp(t, 0.0, 1.0) * 2.0;
    if (u < 1.0) { return mix(a, b, u); }
    return mix(b, c, u - 1.0);
}
fn ramp5(t: f32, a: vec3<f32>, b: vec3<f32>, c: vec3<f32>, d: vec3<f32>, e: vec3<f32>) -> vec3<f32> {
    let u = clamp(t, 0.0, 1.0) * 4.0;
    if (u < 1.0) { return mix(a, b, u); }
    if (u < 2.0) { return mix(b, c, u - 1.0); }
    if (u < 3.0) { return mix(c, d, u - 2.0); }
    return mix(d, e, u - 3.0);
}

@compute @workgroup_size(8, 8)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= p.w || id.y >= p.h) { return; }
    let x = i32(id.x);
    let y = i32(id.y);
    let long = max(p.w, p.h);
    let uv = (vec2<f32>(f32(x), f32(y)) + 0.5) / vec2<f32>(f32(p.w), f32(p.h));
    var c = px(x, y);
    // every effect reads `s` (0, 1, 2) as its own three variants; the middle one is the default look
    let s = min(p.strength, 2u);
    var levels = array<f32, 3>(0.5, 1.0, 1.8);
    let k = levels[s];
    switch p.effect {
        // mono: faded, plain, red filter
        case 1u: {
            let l = luma(c.rgb);
            var v = l;
            if (s == 0u) { v = l * 0.8 + 0.1; }
            if (s == 2u) {
                v = dot(c.rgb, vec3<f32>(0.72, 0.25, 0.03));
                v = clamp((v - 0.5) * 1.2 + 0.5, 0.0, 1.0);
            }
            c = vec4<f32>(vec3<f32>(v), c.a);
        }
        // toning: cyanotype, sepia, selenium
        case 2u: {
            let l = luma(c.rgb);
            if (s == 0u) {
                c = vec4<f32>(l * 0.55, l * 0.82 + 0.03, l + 0.12, c.a);
            } else if (s == 1u) {
                c = vec4<f32>(l * 1.08 + 0.05, l * 0.95 + 0.02, l * 0.74, c.a);
            } else {
                c = vec4<f32>(l + 0.03, l * 0.86, l + 0.06, c.a);
            }
        }
        // solarize, invert, luminance-only invert
        case 3u: {
            if (s == 0u) {
                c = vec4<f32>(select(1.0 - c.rgb, c.rgb, c.rgb < vec3<f32>(0.5)), c.a);
            } else if (s == 1u) {
                c = vec4<f32>(1.0 - c.rgb, c.a);
            } else {
                let l = luma(c.rgb);
                c = vec4<f32>(clamp(c.rgb * ((1.0 - l) / max(l, 0.04)), vec3<f32>(0.0), vec3<f32>(1.0)), c.a);
            }
        }
        // poster: 8, 4 or 3 levels
        case 4u: {
            var steps = array<f32, 3>(8.0, 4.0, 3.0);
            let n = steps[s];
            c = vec4<f32>(round(c.rgb * n) / n, c.a);
        }
        // grain: fine, film, coloured
        case 5u: {
            var cells = array<u32, 3>(1600u, 900u, 450u);
            var amts = array<f32, 3>(0.10, 0.18, 0.30);
            let cell = max(long / cells[s], 1u);
            let cx = id.x / cell;
            let cy = id.y / cell;
            var n = vec3<f32>(hash(cx, cy) - 0.5);
            if (s == 2u) {
                n = vec3<f32>(hash(cx, cy), hash(cx + 13u, cy + 7u), hash(cx + 29u, cy + 3u)) - 0.5;
            }
            c = vec4<f32>(c.rgb + n * amts[s], c.a);
        }
        // pixelate: fine, normal, chunky with a grid
        case 6u: {
            var divs = array<u32, 3>(170u, 96u, 60u);
            let b = i32(max(long / divs[s], 2u));
            c = px((x / b) * b + b / 2, (y / b) * b + b / 2);
            if (s == 2u && (x % b == 0 || y % b == 0)) {
                c = vec4<f32>(c.rgb * 0.55, c.a);
            }
        }
        // blur: motion, gaussian, zoom
        case 7u: {
            if (s == 1u) {
                c = vec4<f32>(disc(x, y, f32(long) / 90.0, false), c.a);
            } else {
                var sum = vec3<f32>(0.0);
                var tot = 0.0;
                let ctr = vec2<f32>(f32(p.w), f32(p.h)) * 0.5;
                let d = vec2<f32>(f32(x), f32(y)) - ctr;
                for (var i = 0; i < 25; i++) {
                    let t = f32(i) / 24.0;
                    var sm = c;
                    if (s == 0u) {
                        sm = px(x + i32(round((t - 0.5) * f32(long) / 28.0)), y);
                    } else {
                        let q = ctr + d * (1.0 - 0.12 * t);
                        sm = px(i32(round(q.x)), i32(round(q.y)));
                    }
                    sum += sm.rgb * sm.a;
                    tot += sm.a;
                }
                c = vec4<f32>(sum / max(tot, 0.0001), c.a);
            }
        }
        // glow stays soft / medium / heavy
        case 8u: {
            let g = disc(x, y, f32(long) / 40.0 * k, true) * 1.4 * k;
            c = vec4<f32>(1.0 - (1.0 - c.rgb) * (1.0 - clamp(g, vec3<f32>(0.0), vec3<f32>(1.0))), c.a);
        }
        // chroma: horizontal, radial, diagonal
        case 9u: {
            var o = vec2<i32>(0);
            if (s == 0u) {
                o = vec2<i32>(i32(f32(long) / 220.0), 0);
            } else if (s == 1u) {
                o = vec2<i32>(round((vec2<f32>(f32(x), f32(y)) - vec2<f32>(f32(p.w), f32(p.h)) * 0.5) * 0.012));
            } else {
                let d = i32(f32(long) / 150.0);
                o = vec2<i32>(d, d);
            }
            c = vec4<f32>(px(x + o.x, y + o.y).r, c.g, px(x - o.x, y - o.y).b, c.a);
        }
        // halation: amber halo, classic red-orange, wide crimson
        case 10u: {
            var radii = array<f32, 3>(90.0, 55.0, 28.0);
            var tints = array<vec3<f32>, 3>(vec3<f32>(1.3, 0.75, 0.35), vec3<f32>(1.6, 0.45, 0.15), vec3<f32>(1.5, 0.12, 0.3));
            let g = disc(x, y, f32(long) / radii[s], true);
            c = vec4<f32>(1.0 - (1.0 - c.rgb) * (1.0 - clamp(g * tints[s], vec3<f32>(0.0), vec3<f32>(1.0))), c.a);
        }
        // CRT: flat, curved, bulging tube with a heavy mask
        case 11u: {
            var curv = array<f32, 3>(0.0, 0.05, 0.11);
            var amts = array<f32, 3>(0.85, 1.0, 1.5);
            var q = uv * 2.0 - 1.0;
            q *= 1.0 + curv[s] * vec2<f32>(q.y * q.y, q.x * q.x);
            let sm = sample_uv(q * 0.5 + 0.5);
            let cell = max(f32(long) / 480.0, 1.0);
            let line = 0.72 + 0.28 * pow(sin(f32(y) / cell * 1.5708), 2.0);
            var mask = vec3<f32>(0.78);
            mask[u32(f32(x) / cell) % 3u] = 1.2;
            let inside = select(0.0, 1.0, max(abs(q.x), abs(q.y)) <= 1.0);
            c = vec4<f32>(mix(sm.rgb, sm.rgb * mask * line, amts[s]) * inside * (1.15 - 0.2 * dot(q, q)), sm.a);
        }
        // lens: mild fisheye, fisheye, pincushion
        case 12u: {
            let q = (uv - 0.5) * 2.0;
            if (s == 2u) {
                c = sample_uv(q * (0.85 + 0.15 * dot(q, q)) * 0.5 + 0.5);
            } else {
                var kk = 0.5;
                if (s == 1u) { kk = 1.0; }
                c = sample_uv(q * (1.0 - 0.45 * kk + 0.315 * kk * dot(q, q)) * 0.5 + 0.5);
            }
        }
        // cross process: teal, classic, magenta
        case 13u: {
            let sm = c.rgb * c.rgb * (3.0 - 2.0 * c.rgb);
            if (s == 0u) {
                c = vec4<f32>(sm.r * 0.85, sm.g * 1.08, c.b * 0.8 + 0.12, c.a);
            } else if (s == 1u) {
                c = vec4<f32>(sm.r * 1.05, sm.g * 1.04, c.b * 0.7 + 0.15, c.a);
            } else {
                c = vec4<f32>(sm.r * 1.12, sm.g * 0.9, c.b * 0.8 + 0.12, c.a);
            }
        }
        // datamosh (simulated): slip sideways, drag blocks, or smear them downwards
        case 14u: {
            var probs = array<f32, 3>(0.18, 0.38, 0.5);
            let b = max(long / 24u, 4u);
            let cell = vec2<u32>(id.x / b, id.y / b);
            let r = hash(cell.x, cell.y);
            if (r > 1.0 - probs[s]) {
                let dx = i32((hash(cell.y, cell.x + 7u) - 0.5) * f32(b) * 3.0);
                var smear = r > 0.85;
                if (s == 0u) { smear = false; }
                if (s == 2u) { smear = true; }
                let sy = select(y, i32(cell.y * b) + i32(id.y % max(b / 6u, 1u)), smear);
                c = px(x + dx, sy);
            }
        }
        // rgb split: vertical, horizontal, diagonal
        case 15u: {
            let d = i32(f32(long) / 70.0);
            var o = vec2<i32>(d, 0);
            if (s == 0u) { o = vec2<i32>(0, d); }
            if (s == 2u) { o = vec2<i32>(d, d); }
            let r = px(x - o.x, y - o.y);
            let b = px(x + o.x, y + o.y);
            c = vec4<f32>(r.r, c.g, b.b, max(c.a, max(r.a, b.a)));
        }
        // film burn: from the left, from the right, from both edges
        case 16u: {
            var kk = array<f32, 3>(0.9, 1.0, 1.3);
            let n = noise(uv * 3.0);
            var along = 1.0 - uv.x;
            if (s == 0u) { along = uv.x; }
            if (s == 2u) { along = abs(uv.x - 0.5) * 2.0; }
            let edge = smoothstep(0.35, 1.0, along * 0.7 + n * 0.55);
            let burn = mix(vec3<f32>(1.0, 0.25, 0.02), vec3<f32>(1.0, 0.9, 0.55), smoothstep(0.6, 1.0, edge)) * edge;
            c = vec4<f32>(1.0 - (1.0 - c.rgb) * (1.0 - clamp(burn * kk[s], vec3<f32>(0.0), vec3<f32>(1.0))), max(c.a, edge));
        }
        // glitch: a few wide slips, many bands, dense hard tears
        case 17u: {
            var bands = array<f32, 3>(14.0, 28.0, 64.0);
            var shift = array<f32, 3>(0.1, 0.14, 0.2);
            var thr = array<f32, 3>(0.75, 0.65, 0.5);
            var spl = array<f32, 3>(0.7, 1.0, 1.6);
            let band = u32(uv.y * bands[s]);
            let r = hash(band, 11u);
            var dx = 0;
            if (r > thr[s]) { dx = i32((hash(band, 23u) - 0.5) * f32(p.w) * shift[s]); }
            let d = i32(f32(long) / 120.0 * spl[s]);
            let m = px(x + dx, y);
            c = vec4<f32>(px(x + dx + d, y).r, m.g, px(x + dx - d, y).b, m.a);
        }
        case 18u: {
            let size = vec2<f32>(f32(p.w), f32(p.h));
            let q = (uv - 0.5) * size;
            var folds = array<f32, 3>(6.0, 8.0, 14.0);
            let seg = 6.2831853 / folds[s];
            var a = atan2(q.y, q.x);
            a = a - seg * floor(a / seg);
            a = abs(a - seg * 0.5);
            c = sample_uv(vec2<f32>(cos(a), sin(a)) * length(q) / size + 0.5);
        }
        // prism: soft fan, classic fan, linear spectral smear
        case 19u: {
            var spread = array<f32, 3>(0.05, 0.09, 0.0);
            var sum = vec3<f32>(0.0);
            var wt = vec3<f32>(0.0);
            var al = 0.0;
            for (var i = 0; i < 9; i++) {
                let t = f32(i) / 8.0;
                var q = (uv - 0.5) * (1.0 + (t - 0.5) * spread[s]) + 0.5;
                if (s == 2u) { q = uv + vec2<f32>((t - 0.5) * 0.05, 0.0); }
                let sm = sample_uv(q);
                let wgt = max(vec3<f32>(1.0) - abs(vec3<f32>(t) - vec3<f32>(0.0, 0.5, 1.0)) * 2.0, vec3<f32>(0.0));
                sum += sm.rgb * wgt;
                wt += wgt;
                al = max(al, sm.a);
            }
            c = vec4<f32>(sum / wt, al);
        }
        // orton: subtle, classic, warm dream haze
        case 21u: {
            var rad = array<f32, 3>(110.0, 70.0, 40.0);
            var amt = array<f32, 3>(0.45, 0.65, 0.9);
            let soft = disc(x, y, f32(long) / rad[s], false);
            let lift = 1.0 - (1.0 - c.rgb) * (1.0 - soft * amt[s]);
            var warm = vec3<f32>(1.0);
            if (s == 2u) { warm = vec3<f32>(1.1, 1.0, 0.88); }
            c = vec4<f32>(mix(lift, lift * soft * 1.25, 0.35) * warm, c.a);
        }
        // infrared: mono, classic, aerochrome
        case 22u: {
            if (s == 0u) {
                let v = clamp(c.g * 1.5 + c.r * 0.25 - c.b * 0.55, 0.0, 1.0);
                c = vec4<f32>(vec3<f32>(v), c.a);
            } else if (s == 1u) {
                let v = clamp(c.g * 1.5 + c.r * 0.25 - c.b * 0.55, 0.0, 1.0);
                c = vec4<f32>(v, c.r * 0.55 + c.b * 0.2, c.b * 0.75 + c.r * 0.1, c.a);
            } else {
                c = vec4<f32>(clamp(c.g * 1.4 + c.r * 0.15, 0.0, 1.0), c.r * 0.6 + c.b * 0.15, c.b * 0.9, c.a);
            }
        }
        // ASCII: mono terminal, full colour, green phosphor rain
        case 23u: {
            var divs = array<u32, 3>(190u, 128u, 100u);
            let cell = max(long / divs[s], 5u);
            let m = px(i32(id.x / cell * cell + cell / 2u), i32(id.y / cell * cell + cell / 2u));
            var glyphs = array<u32, 9>(0u, 4096u, 65600u, 163153u, 15255086u, 13121101u, 15252014u, 13195790u, 11512810u);
            let l = luma(m.rgb);
            let g = glyphs[u32(clamp(l * 8.99, 0.0, 8.0))];
            let gx = (id.x % cell) * 5u / cell;
            let gy = (id.y % cell) * 5u / cell;
            let on = f32((g >> (gy * 5u + gx)) & 1u);
            var ink = min(m.rgb * 1.35 + 0.12, vec3<f32>(1.0));
            var bg = vec3<f32>(0.03);
            if (s == 0u) {
                ink = vec3<f32>(0.92, 0.94, 0.96);
            } else if (s == 2u) {
                ink = vec3<f32>(0.15, 1.0, 0.35) * (0.35 + 0.9 * l);
                bg = vec3<f32>(0.0, 0.025, 0.0);
            }
            c = vec4<f32>(mix(bg, ink, on), m.a);
        }
        // ink: pure line art, ink wash, blueprint
        case 24u: {
            let d = i32(max(long / 700u, 1u));
            let tl = lum_at(x - d, y - d); let tr = lum_at(x + d, y - d);
            let bl = lum_at(x - d, y + d); let br = lum_at(x + d, y + d);
            let gx = tr + br + 2.0 * lum_at(x + d, y) - tl - bl - 2.0 * lum_at(x - d, y);
            let gy = bl + br + 2.0 * lum_at(x, y + d) - tl - tr - 2.0 * lum_at(x, y - d);
            let line = smoothstep(0.15, 0.5, sqrt(gx * gx + gy * gy));
            let wash = floor(luma(c.rgb) * 3.0 + 0.6) / 3.0;
            if (s == 0u) {
                c = vec4<f32>(mix(vec3<f32>(0.97), vec3<f32>(0.05), line), c.a);
            } else if (s == 1u) {
                c = vec4<f32>(mix(vec3<f32>(0.95, 0.93, 0.87) * (0.35 + 0.65 * wash), vec3<f32>(0.06), line), c.a);
            } else {
                c = vec4<f32>(mix(vec3<f32>(0.06, 0.18, 0.42) * (0.7 + 0.6 * wash), vec3<f32>(0.9, 0.95, 1.0), line), c.a);
            }
        }
        // halftone: mono dots, CMY screens, coarse saturated pop dots
        case 25u: {
            var divs = array<f32, 3>(150.0, 130.0, 70.0);
            let cell = max(f32(long) / divs[s], 3.0);
            if (s == 0u) {
                let ink = dot_screen(x, y, cell, 0.785, 1.0 - luma(c.rgb));
                c = vec4<f32>(mix(vec3<f32>(0.98), vec3<f32>(0.04), ink), c.a);
            } else {
                var src = c.rgb;
                if (s == 2u) { src = clamp((src - luma(src)) * 1.5 + luma(src), vec3<f32>(0.0), vec3<f32>(1.0)); }
                var ink = vec3<f32>(0.0);
                var angles = array<f32, 3>(0.26, 1.31, 0.0);
                for (var i = 0; i < 3; i++) {
                    ink[i] = dot_screen(x, y, cell, angles[i], 1.0 - src[i]);
                }
                c = vec4<f32>(1.0 - ink, c.a);
            }
        }
        // newsprint: fine, classic, red ink
        case 26u: {
            var divs = array<f32, 3>(260.0, 170.0, 170.0);
            let cell = max(f32(long) / divs[s], 2.5);
            let ink = dot_screen(x, y, cell, 0.785, 1.0 - luma(c.rgb));
            let grain = (hash(id.x / 2u, id.y / 2u) - 0.5) * 0.1;
            var dark = vec3<f32>(0.13, 0.12, 0.11);
            if (s == 2u) { dark = vec3<f32>(0.55, 0.08, 0.06); }
            c = vec4<f32>(mix(vec3<f32>(0.85, 0.82, 0.73), dark, ink) + grain, c.a);
        }
        // silver gelatin: soft, classic, hard and grainy
        case 27u: {
            var gr = array<f32, 3>(0.05, 0.11, 0.2);
            var vig = array<f32, 3>(0.3, 0.5, 0.8);
            var l = dot(c.rgb, vec3<f32>(0.35, 0.55, 0.1));
            if (s == 0u) { l = l * 0.85 + 0.08; }
            if (s >= 1u) { l = l * l * (3.0 - 2.0 * l); }
            if (s == 2u) { l = l * l * (3.0 - 2.0 * l); }
            let cell = max(long / 1100u, 1u);
            l += (hash(id.x / cell, id.y / cell) - 0.5) * gr[s];
            let q = uv - 0.5;
            c = vec4<f32>(vec3<f32>(l) * vec3<f32>(1.02, 1.0, 0.97) * (1.0 - dot(q, q) * vig[s]), c.a);
        }
        // CRT modulation: wobbling sync, rainbow carrier, rolling tracking bars
        case 28u: {
            let w = f32(p.w);
            var wob = 0.0;
            var carrier = vec3<f32>(0.0);
            var hum = 1.0;
            var streak = 0.0;
            if (s == 0u) {
                wob = sin(uv.y * 60.0) * w * 0.012 + sin(uv.y * 9.0) * w * 0.016;
                hum = 0.95 + 0.05 * sin(uv.y * 25.0);
            } else if (s == 1u) {
                wob = sin(uv.y * 90.0) * w * 0.004 + sin(uv.y * 13.0) * w * 0.006;
                let ph = uv.x * 420.0 + uv.y * 60.0;
                carrier = 0.22 * vec3<f32>(sin(ph), sin(ph + 2.09), sin(ph + 4.19));
                hum = 0.9 + 0.1 * sin(uv.y * 25.0);
            } else {
                let band = fract(uv.y * 0.9 + 0.31);
                let tear = smoothstep(0.0, 0.08, band) * (1.0 - smoothstep(0.08, 0.3, band));
                let line = u32(uv.y * f32(p.h) / 3.0);
                wob = tear * (hash(line, 5u) - 0.3) * w * 0.07 + sin(uv.y * 7.0) * w * 0.003;
                hum = 0.78 + 0.22 * pow(0.5 + 0.5 * sin(uv.y * 5.5 + 1.0), 2.0);
                streak = step(0.985, hash(line, 41u)) * 0.45 + tear * 0.25;
                carrier = vec3<f32>(0.08 * sin(uv.y * 700.0));
            }
            let m = px(x + i32(wob), y);
            c = vec4<f32>((m.rgb * (1.0 + carrier) + streak) * hum, m.a);
        }
        // line raster: phosphor lines, engraving, diagonal hatch
        case 29u: {
            let l = clamp(luma(c.rgb), 0.0, 1.0);
            let pitch = max(f32(long) / 150.0, 3.0);
            var coord = f32(x);
            if (s == 1u) { coord = f32(y); }
            if (s == 2u) { coord = (f32(x) + f32(y)) * 0.7071; }
            let dist = abs(fract(coord / pitch) - 0.5) * 2.0;
            var wid = l;
            if (s != 0u) { wid = 1.0 - l; }
            let aa = 3.0 / pitch;
            var on = 1.0 - smoothstep(wid - aa, wid + aa, dist);
            if (s == 2u && l < 0.4) {
                let d2 = abs(fract((f32(x) - f32(y)) * 0.7071 / pitch) - 0.5) * 2.0;
                on = max(on, 1.0 - smoothstep(0.6 - l - aa, 0.6 - l + aa, d2));
            }
            if (s == 0u) {
                c = vec4<f32>(mix(vec3<f32>(0.0, 0.03, 0.03), vec3<f32>(0.1, 1.0, 0.8) * (0.3 + 0.85 * l), on), c.a);
            } else if (s == 1u) {
                c = vec4<f32>(mix(vec3<f32>(0.94, 0.92, 0.86), vec3<f32>(0.08, 0.07, 0.07), on), c.a);
            } else {
                c = vec4<f32>(mix(vec3<f32>(0.95, 0.93, 0.88), vec3<f32>(0.1, 0.09, 0.2), on), c.a);
            }
        }
        // stipple: fine dots, classic, dissolving towards the edges
        case 30u: {
            var cells = array<u32, 3>(1500u, 800u, 800u);
            let cell = max(long / cells[s], 1u);
            var l = smoothstep(0.12, 0.88, luma(c.rgb));
            if (s == 2u) { l = clamp(l + 0.8 * smoothstep(0.25, 0.75, length(uv - 0.5) * 1.4), 0.0, 1.0); }
            let n = hash(id.x / cell, id.y / cell);
            var paper = vec3<f32>(0.80, 0.85, 0.88);
            if (s == 1u) { paper = vec3<f32>(0.95, 0.93, 0.87); }
            c = vec4<f32>(mix(paper, vec3<f32>(0.03, 0.03, 0.04), step(l, n)), c.a);
        }
        // neon edge: glowing outlines over a dimmed mono photo
        case 31u: {
            let d1 = i32(max(long / 900u, 1u));
            let e1 = smoothstep(0.1, 0.6, sobel(x, y, d1));
            let e2 = smoothstep(0.05, 0.5, sobel(x, y, d1 * 4));
            var glow = vec3<f32>(0.75, 0.25, 1.0);
            if (s == 1u) { glow = vec3<f32>(0.1, 0.9, 1.0); }
            if (s == 2u) { glow = vec3<f32>(1.0, 0.3, 0.45); }
            let e = e1 + 0.5 * e2;
            c = vec4<f32>(vec3<f32>(luma(c.rgb)) * 0.5 + glow * e * 1.1 + vec3<f32>(e1 * e1 * 0.35), c.a);
        }
        // ordered dither: 1-bit, Game Boy, amber
        case 32u: {
            let cell = max(long / 420u, 1u);
            let m = px(i32(id.x / cell * cell), i32(id.y / cell * cell));
            var bayer = array<f32, 16>(0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0);
            let b = (bayer[(id.y / cell % 4u) * 4u + (id.x / cell % 4u)] + 0.5) / 16.0;
            let l = luma(m.rgb);
            if (s == 0u) {
                c = vec4<f32>(vec3<f32>(step(b, l)), m.a);
            } else {
                var pal = array<vec3<f32>, 8>(
                    vec3<f32>(0.059, 0.22, 0.059), vec3<f32>(0.188, 0.384, 0.188), vec3<f32>(0.545, 0.675, 0.059), vec3<f32>(0.608, 0.737, 0.059),
                    vec3<f32>(0.05, 0.02, 0.0), vec3<f32>(0.35, 0.15, 0.0), vec3<f32>(0.8, 0.45, 0.05), vec3<f32>(1.0, 0.75, 0.2));
                let q = u32(clamp(l + (b - 0.5) * 0.34, 0.0, 0.999) * 4.0);
                c = vec4<f32>(pal[q + (s - 1u) * 4u], m.a);
            }
        }
        // thermal camera: rainbow, iron, arctic
        case 33u: {
            let t = clamp((luma(c.rgb) - 0.05) * 1.1, 0.0, 1.0);
            var col = vec3<f32>(0.0);
            if (s == 0u) {
                col = ramp5(t, vec3<f32>(0.0, 0.0, 0.5), vec3<f32>(0.0, 0.6, 1.0), vec3<f32>(0.1, 0.9, 0.2), vec3<f32>(1.0, 0.9, 0.0), vec3<f32>(1.0, 0.1, 0.0));
            } else if (s == 1u) {
                col = ramp5(t, vec3<f32>(0.0, 0.0, 0.05), vec3<f32>(0.35, 0.0, 0.5), vec3<f32>(0.85, 0.1, 0.15), vec3<f32>(1.0, 0.65, 0.05), vec3<f32>(1.0, 1.0, 0.85));
            } else {
                col = ramp5(t, vec3<f32>(0.0, 0.0, 0.08), vec3<f32>(0.1, 0.2, 0.6), vec3<f32>(0.2, 0.7, 0.9), vec3<f32>(0.7, 0.95, 1.0), vec3<f32>(1.0, 1.0, 1.0));
            }
            c = vec4<f32>(col, c.a);
        }
        // duotone gradient maps
        case 34u: {
            let t = smoothstep(0.02, 0.98, luma(c.rgb));
            var col = vec3<f32>(0.0);
            if (s == 0u) {
                col = ramp3(t, vec3<f32>(0.01, 0.07, 0.12), vec3<f32>(0.25, 0.45, 0.5), vec3<f32>(1.0, 0.72, 0.4));
            } else if (s == 1u) {
                col = ramp3(t, vec3<f32>(0.1, 0.0, 0.25), vec3<f32>(0.8, 0.2, 0.7), vec3<f32>(0.3, 0.95, 1.0));
            } else {
                col = ramp3(t, vec3<f32>(0.0, 0.02, 0.12), vec3<f32>(0.1, 0.25, 0.75), vec3<f32>(1.0, 0.82, 0.3));
            }
            c = vec4<f32>(col, c.a);
        }
        // tilt shift: horizontal band, vertical band, iris
        case 35u: {
            let q = uv - 0.5;
            var dist = abs(q.y);
            if (s == 1u) { dist = abs(q.x); }
            if (s == 2u) { dist = length(q) * 0.9; }
            let rad = f32(long) / 55.0 * smoothstep(0.12, 0.42, dist);
            if (rad > 0.8) {
                c = vec4<f32>(disc(x, y, rad, false), c.a);
            }
            if (s == 0u) {
                let l = luma(c.rgb);
                c = vec4<f32>(vec3<f32>(l) + (c.rgb - l) * 1.25, c.a);
            }
        }
        // crystallize: voronoi cells, stained glass, big facets
        case 36u: {
            var divs = array<f32, 3>(44.0, 26.0, 14.0);
            let cs = f32(long) / divs[s];
            let g = vec2<f32>(f32(x), f32(y)) / cs;
            let gi = vec2<i32>(floor(g));
            var d1 = 10.0;
            var d2 = 10.0;
            var best = g;
            for (var j = -1; j <= 1; j++) {
                for (var i = -1; i <= 1; i++) {
                    let cell = gi + vec2<i32>(i, j);
                    let cu = vec2<u32>(vec2<i32>(cell.x + 64, cell.y + 64));
                    let pt = vec2<f32>(cell) + vec2<f32>(hash(cu.x, cu.y), hash(cu.y + 91u, cu.x + 17u));
                    let d = distance(g, pt);
                    if (d < d1) { d2 = d1; d1 = d; best = pt; } else if (d < d2) { d2 = d; }
                }
            }
            var m = px(i32(best.x * cs), i32(best.y * cs));
            if (s == 1u) { m = vec4<f32>(m.rgb * mix(0.12, 1.0, smoothstep(0.0, 0.1, d2 - d1)), m.a); }
            if (s == 2u) {
                let sh = (hash(u32(best.x * 100.0), u32(best.y * 100.0)) - 0.5) * 0.35;
                m = vec4<f32>(m.rgb * (1.0 + sh), m.a);
            }
            c = m;
        }
        // warp: swirl, ripple, waves
        case 37u: {
            let size = vec2<f32>(f32(p.w), f32(p.h));
            let half_min = 0.5 * min(size.x, size.y);
            let d = (uv - 0.5) * size / half_min;
            let r = length(d);
            var q = uv;
            if (s == 0u) {
                let a = 3.2 * pow(max(1.0 - r, 0.0), 2.0);
                let rd = vec2<f32>(d.x * cos(a) - d.y * sin(a), d.x * sin(a) + d.y * cos(a));
                q = 0.5 + rd * half_min / size;
            } else if (s == 1u) {
                q = uv + d / max(r, 0.0001) * sin(r * 30.0) * 0.007;
            } else {
                q = uv + vec2<f32>(sin(uv.y * 18.0) * 0.012, sin(uv.x * 14.0) * 0.008);
            }
            c = bilin(q);
        }
        // emboss: grey relief, colour relief, metal
        case 38u: {
            let d = i32(max(long / 900u, 1u));
            let diff = lum_at(x - d, y - d) - lum_at(x + d, y + d);
            if (s == 0u) {
                c = vec4<f32>(vec3<f32>(clamp(0.5 + diff * 2.5, 0.0, 1.0)), c.a);
            } else if (s == 1u) {
                c = vec4<f32>(c.rgb * clamp(1.0 + diff * 2.5, 0.2, 2.0), c.a);
            } else {
                let v = clamp(0.5 + diff * 4.0 + (luma(c.rgb) - 0.5) * 0.3, 0.0, 1.0);
                c = vec4<f32>(vec3<f32>(v * v * (3.0 - 2.0 * v)) * vec3<f32>(0.92, 0.95, 1.05), c.a);
            }
        }
        default: {}
    }
    dst[id.y * p.w + id.x] = pack4x8unorm(clamp(c, vec4<f32>(0.0), vec4<f32>(1.0)));
}