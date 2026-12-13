// One pipeline for everything abner draws: rounded/bordered rects, video
// quads, compare modes (delta / split / checker / blend), and glyph quads.
// Instanced unit quads, logical-pixel coordinates, top-left origin
// (the switchblade tile-shader shape, minus the grid machinery).

struct U {
    viewport: vec2<f32>,
    _pad: vec2<f32>,
    // The launch plate's rect this frame, logical px (see mode 11).
    plate: vec4<f32>,
};
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var tex_a: texture_2d<f32>;
@group(0) @binding(2) var tex_b: texture_2d<f32>;
@group(0) @binding(3) var tex_g: texture_2d<f32>;
@group(0) @binding(4) var samp: sampler;
// The launch wordmark. One texture for the life of the process, bound in
// every group so mode 7 needs no batch key of its own.
@group(0) @binding(5) var tex_l: texture_2d<f32>;
@group(0) @binding(6) var tex_m: texture_2d<f32>;
// The launch plate — bound in every group for the same reason as the
// wordmark, so modes 10 and 11 need no batch key either.
@group(0) @binding(7) var tex_p: texture_2d<f32>;
// The launch window's recent-file thumbnails, one cell per tile.
@group(0) @binding(8) var tex_t: texture_2d<f32>;

struct In {
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) uv: vec4<f32>,
    @location(3) color: vec4<f32>,
    @location(4) mode: f32,
    @location(5) p0: f32,
    @location(6) p1: f32,
    @location(7) pad: f32,
    @location(8) clip_bounds: vec4<f32>,
    @location(9) clip_radii: vec4<f32>,
};

struct Out {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) local: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) @interpolate(flat) mode: u32,
    @location(4) p0: f32,
    @location(5) p1: f32,
    @location(6) size: vec2<f32>,
    // Mode 0 reuses the (otherwise unused) uv slot as a flat border
    // colour, so borders cost no extra vertex attribute.
    @location(7) @interpolate(flat) border: vec4<f32>,
    @location(8) @interpolate(flat) pad: f32,
    // Window position, logical px — mode 11 finds the plate under itself.
    @location(9) screen: vec2<f32>,
    @location(10) @interpolate(flat) clip_bounds: vec4<f32>,
    @location(11) @interpolate(flat) clip_radii: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vi: u32, in: In) -> Out {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0),
    );
    let c = corners[vi];
    let local = c * in.size;
    let p = in.pos + local;
    var out: Out;
    out.pos = vec4<f32>((p / u.viewport) * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.uv = mix(in.uv.xy, in.uv.zw, c);
    out.local = local;
    out.color = in.color;
    out.mode = u32(in.mode);
    out.p0 = in.p0;
    out.p1 = in.p1;
    out.size = in.size;
    out.border = in.uv;
    out.pad = in.pad;
    out.screen = p;
    out.clip_bounds = in.clip_bounds;
    out.clip_radii = in.clip_radii;
    return out;
}

/// Signed distance to a rounded box centred on the origin. Negative
/// inside, positive outside — the standard iq formulation.
fn sd_round_box(p: vec2<f32>, half: vec2<f32>, r: f32) -> f32 {
    let q = abs(p) - half + vec2<f32>(r, r);
    return length(max(q, vec2<f32>(0.0, 0.0))) + min(max(q.x, q.y), 0.0) - r;
}

/// Signed distance to the triangle (a, b, c) — iq's exact formulation.
fn sd_triangle(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>, c: vec2<f32>) -> f32 {
    let e0 = b - a; let e1 = c - b; let e2 = a - c;
    let v0 = p - a; let v1 = p - b; let v2 = p - c;
    let pq0 = v0 - e0 * clamp(dot(v0, e0) / dot(e0, e0), 0.0, 1.0);
    let pq1 = v1 - e1 * clamp(dot(v1, e1) / dot(e1, e1), 0.0, 1.0);
    let pq2 = v2 - e2 * clamp(dot(v2, e2) / dot(e2, e2), 0.0, 1.0);
    let s = sign(e0.x * e2.y - e0.y * e2.x);
    let d = min(min(vec2<f32>(dot(pq0, pq0), s * (v0.x * e0.y - v0.y * e0.x)),
                    vec2<f32>(dot(pq1, pq1), s * (v1.x * e1.y - v1.y * e1.x))),
                    vec2<f32>(dot(pq2, pq2), s * (v2.x * e2.y - v2.y * e2.x)));
    return -sqrt(d.x) * sign(d.y);
}

/// Analytic 1-pixel coverage from a signed distance, using the screen
/// derivative so the antialiasing stays one PHYSICAL pixel wide at any
/// scale factor or window size.
fn cov(d: f32) -> f32 {
    return clamp(0.5 - d / max(fwidth(d), 1e-4), 0.0, 1.0);
}

/// UI colours are authored as sRGB hex (straight off the design), but the
/// surface is `*UnormSrgb` — the hardware encodes whatever the shader
/// writes, so a raw sRGB value gets encoded a second time and lands pale
/// and desaturated. Decode here so #a6e22e reaches the glass as #a6e22e.
/// Video modes need no such fix: their textures are sRGB too, so sampling
/// already decodes them to linear.
fn ui_color(c: vec4<f32>) -> vec4<f32> {
    let lo = c.rgb / 12.92;
    let hi = pow((c.rgb + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return vec4<f32>(select(hi, lo, c.rgb <= vec3<f32>(0.04045)), c.a);
}

// Modes (keep in sync with render.rs):
// 0 rect (p0 radius, p1 border width, uv = border colour,
//   pad 1 fade up, 2 fade down, 3 fade out to both sides)
// 1 video A  2 delta |A-B|*gain  3 split at p0  4 checker(p0 px)
// 5 blend mix(A,B,p0)  6 glyph (tex_g.r * color)  7 logo (tex_l * color.a)
// 8 binary mask (tex_m.r selects red/blue, alpha 0.5)
// 9 triangle filling the quad, pointing right (p1 = 1: left), p0 corner radius
// 10 launch plate (tex_p * color.a)
// 11 wordmark projected onto the plate's floor (p0 pinhole distance,
//    p1 floor tilt, pad the standing mark's height, uv slot = its ink box)
// 12 the wordmark's silhouette as a soft shadow (p0 = mip level)
// 13 launch overlays: p0 0 radial vignette in color, 1 scanlines in color
// 14 recent-file thumbnail (tex_t * color.a), clipped to a p0-radius rounded box
// 15 diagonal hatch in a p0-radius rounded box: color / uv slot alternate every p1/2 px along 135°
// 16 shadow: p0 quad spread, p1 softness, pad 1 inner / 0 outer / -(1 + radius) tooltip

// Google's Turbo colormap, polynomial fit (Mikhailov, 2019), sRGB out.
fn turbo(x: f32) -> vec3<f32> {
    let r = 0.13572138 + x * (4.61539260 + x * (-42.66032258 + x * (132.13108234 + x * (-152.94239396 + x * 59.28637943))));
    let g = 0.09140261 + x * (2.19418839 + x * (4.84296658 + x * (-14.18503333 + x * (4.27729857 + x * 2.82956604))));
    let b = 0.10667330 + x * (12.64194608 + x * (-60.58204836 + x * (110.36276771 + x * (-89.90310912 + x * 27.34824973))));
    return clamp(vec3<f32>(r, g, b), vec3<f32>(0.0), vec3<f32>(1.0));
}

// Signed difference in [-1, 1], sRGB out: mid grey at 0, toward warm
// orange for A brighter, cool blue for B brighter.
fn signed_map(s: f32) -> vec3<f32> {
    let grey = vec3<f32>(0.5);
    let warm = vec3<f32>(1.0, 0.55, 0.1);
    let cool = vec3<f32>(0.15, 0.55, 1.0);
    return mix(grey, select(cool, warm, s > 0.0), abs(s));
}

// Video textures are premultiplied for filtering. The render target uses straight alpha.
fn straight_video(c: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(c.rgb / max(c.a, 1e-5), c.a);
}

fn shade(in: Out) -> vec4<f32> {
    // Sample unconditionally (uniform control flow), select after.
    let a = textureSample(tex_a, samp, in.uv);
    let b = textureSample(tex_b, samp, in.uv);
    let g = textureSample(tex_g, samp, in.uv).r;
    let l = textureSample(tex_l, samp, in.uv);
    let pl = textureSample(tex_p, samp, in.uv);
    let th = textureSample(tex_t, samp, in.uv);
    switch in.mode {
        case 16u: {
            let edge = min(min(in.local.x, in.local.y),
                           min(in.size.x - in.local.x, in.size.y - in.local.y));
            let softness = max(in.p1, 1.0);
            var alpha: f32;
            if in.pad > 0.5 {
                // Only the inside edge of the document canvas is shaded.
                alpha = 1.0 - smoothstep(0.0, softness, edge);
            } else if in.pad < 0.0 {
                let half = in.size * 0.5 - vec2<f32>(in.p0);
                let radius = clamp(-in.pad - 1.0, 0.0, min(half.x, half.y));
                let d = sd_round_box(in.local - in.size * 0.5, half, radius);
                alpha = 1.0 - smoothstep(-softness, softness, d);
            } else {
                let half = in.size * 0.5 - vec2<f32>(in.p0);
                let d = sd_round_box(in.local - in.size * 0.5, half, 0.0);
                alpha = (1.0 - smoothstep(0.0, softness, d)) * (1.0 - cov(d));
            }
            return vec4<f32>(0.0, 0.0, 0.0, in.color.a * alpha);
        }
        case 0u: {
            let half = in.size * 0.5;
            let r = clamp(in.p0, 0.0, min(half.x, half.y));
            let d = sd_round_box(in.local - half, half, r);
            var col = ui_color(in.color);
            // Border band: the outer `p1` pixels take the border colour,
            // so a transparent fill leaves a hairline outline. Mixed
            // PREMULTIPLIED: straight colours of different alpha mix into
            // a fringe — a faint white border over an opaque dark fill
            // came out as a solid grey ring along the AA edge, whatever
            // the border's alpha said.
            if in.p1 > 0.0 {
                let bd = ui_color(in.border);
                let pm = mix(vec4<f32>(bd.rgb * bd.a, bd.a), vec4<f32>(col.rgb * col.a, col.a),
                             cov(d + in.p1));
                col = vec4<f32>(pm.rgb / max(pm.a, 1e-5), pm.a);
            }
            var alpha = col.a * cov(d);
            // Bottom-anchored scrim: opaque at the bottom edge, fading
            // out toward the top (the transport's gradient backing). The
            // ramp is gamma'd rather than linear — a straight ramp is
            // still ~70% transparent where the controls sit, which loses
            // them entirely against bright footage.
            // …and it SATURATES rather than ramping the whole height:
            // blending is linear-space on an sRGB target, so even 0.7
            // alpha only cuts perceived brightness by ~40%. The lower
            // part is fully opaque; only the lead-in above the controls
            // gradates.
            // pad 2 is the same ramp hung the other way up (opaque at
            // the top edge): the launch plate needs a ground under the
            // traffic lights as well as one under its message.
            // pad 3 fades the other axis, out to both ends from a peak in
            // the middle: a hairline rule that dissolves into the ground.
            if in.pad > 2.5 {
                let fx = clamp(in.local.x / max(in.size.x, 1.0), 0.0, 1.0);
                alpha = alpha * (1.0 - abs(fx * 2.0 - 1.0));
            } else if in.pad > 0.5 {
                let f = clamp(in.local.y / max(in.size.y, 1.0), 0.0, 1.0);
                let t = select(f, 1.0 - f, in.pad > 1.5);
                alpha = alpha * smoothstep(0.0, 0.5, t);
            }
            return vec4<f32>(col.rgb, alpha);
        }
        case 1u: {
            // p0 is an optional corner radius for source-card thumbnails.
            let d = sd_round_box(in.local - in.size * 0.5, in.size * 0.5, in.p0);
            return vec4<f32>(straight_video(a).rgb, a.a * select(1.0, cov(d), in.p0 > 0.0));
        }
        case 2u: {
            // p0: 0 grey |A-B|, 1 heat (largest channel), 2 signed luma.
            // The colour maps are authored in sRGB like the UI's (`ui_color`),
            // and their CPU twin in app.rs draws the legend.
            let d = a.rgb - b.rgb;
            if in.p0 > 1.5 {
                let s = clamp(dot(d, vec3<f32>(0.2126, 0.7152, 0.0722)) * in.p1, -1.0, 1.0);
                return ui_color(vec4<f32>(signed_map(s), 1.0));
            }
            if in.p0 > 0.5 {
                let m = clamp(max(max(abs(d.r), abs(d.g)), abs(d.b)) * in.p1, 0.0, 1.0);
                return ui_color(vec4<f32>(turbo(m), 1.0));
            }
            return vec4<f32>(abs(d) * in.p1, 1.0);
        }
        case 3u: {
            let edge = in.p0 * in.size.x;
            if abs(in.local.x - edge) < 0.75 {
                return vec4<f32>(1.0, 1.0, 1.0, 0.9);
            }
            if in.local.x < edge {
                return straight_video(a);
            }
            return straight_video(b);
        }
        case 4u: {
            let cell = vec2<i32>(floor(in.local / max(in.p0, 1.0)));
            if ((cell.x + cell.y) & 1) == 0 {
                return straight_video(a);
            }
            return straight_video(b);
        }
        case 5u: {
            return straight_video(mix(a, b, in.p0));
        }
        case 6u: {
            let c = ui_color(in.color);
            // Blending is linear, so a dark glyph's edge coverage over a light
            // chip lands far too bright once the surface re-encodes it (0.3
            // linear reads 0.58 sRGB): thin black type on amber came out
            // brown. Dark ink lifts its coverage by the same 2.2 curve the
            // launch overlays use; light ink on dark ground is left alone.
            let lum = dot(c.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
            let lifted = 1.0 - pow(1.0 - g, 2.2);
            let cov = mix(g, lifted, smoothstep(0.3, 0.05, lum));
            return vec4<f32>(c.rgb, c.a * cov);
        }
        case 8u: {
            // Exact binary texel selection: no purple interpolation at mask edges.
            let size = textureDimensions(tex_m);
            let p = clamp(vec2<i32>(in.uv * vec2<f32>(size)), vec2<i32>(0), vec2<i32>(size) - vec2<i32>(1));
            let painted = textureLoad(tex_m, p, 0).r > 0.5;
            // p0 picks the look: 0 the red / blue wash, 1 only the painted
            // pixels over plain footage, 2 the mask itself, white on black.
            // 3: a detection under review. The texture carries the mask at
            // full value and the proposed pixels at a middle one, in orange.
            if (in.p0 > 2.5) {
                let v = textureLoad(tex_m, p, 0).r;
                if (v > 0.75) { return vec4<f32>(0.0, 0.3, 1.0, 0.6); }
                return vec4<f32>(1.0, 0.45, 0.0, select(0.0, 0.85, v > 0.2));
            }
            if (in.p0 > 1.5) { return vec4<f32>(vec3<f32>(select(0.0, 1.0, painted)), 1.0); }
            if (in.p0 > 0.5) { return vec4<f32>(0.0, 0.3, 1.0, select(0.0, 0.6, painted)); }
            return vec4<f32>(select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), painted), 0.5);
        }
        case 9u: {
            // Inset by the radius, then grow back by it: rounded corners
            // without changing the triangle's footprint.
            let r = in.p0;
            var w = in.size.x; var h = in.size.y;
            var p = in.local;
            // p1: 0 points right, 1 left, 2 down (the axes swap).
            if in.p1 > 1.5 { p = p.yx; w = in.size.y; h = in.size.x; }
            else if in.p1 > 0.5 { p.x = w - p.x; }
            let d = sd_triangle(p, vec2<f32>(r, r * 1.7), vec2<f32>(w - r * 1.2, h * 0.5),
                                vec2<f32>(r, h - r * 1.7)) - r;
            let c = ui_color(in.color);
            return vec4<f32>(c.rgb, c.a * cov(d));
        }
        case 7u: {
            // The logo texture is sRGB, so sampling already decoded it —
            // no ui_color here. Its alpha is straight (not premultiplied),
            // which is what ALPHA_BLENDING expects; color.a fades the
            // whole mark.
            return vec4<f32>(l.rgb, l.a * in.color.a);
        }
        case 10u: {
            // Already decoded by the sample (the plate texture is sRGB),
            // so no ui_color. color.a is the launch window's alpha: the
            // desktop still shows faintly through, as it did when this
            // window was a flat clear.
            return vec4<f32>(pl.rgb, pl.a * in.color.a);
        }
        case 11u: {
            // Lay the mark flat on the floor. The quad is hinged along
            // its TOP edge (the horizon) and tilted `p1` away from the
            // viewer, so inverting the pinhole projection turns a screen
            // row into a distance along the ground: near the horizon a
            // pixel covers a lot of mark, near the viewer very little,
            // which is the same hyperbola that makes the grid converge.
            // A straight vertical flip would be a mirror on glass; this
            // is light on a floor.
            let ct = cos(in.p1);
            let st = sin(in.p1);
            let persp = max(in.p0, 1.0);
            let src_h = max(in.pad, 1.0);
            let y_src = in.local.y * persp / max(persp * ct + in.local.y * st, 1e-3);
            // How much the plane widens at that distance, and the mark's
            // own width — the quad was sized as width * this at its far
            // end, so dividing recovers it without another attribute.
            let k = persp / max(persp - y_src * st, 1e-3);
            let src_w = in.size.x * max(persp - src_h * st, 1e-3) / persp;
            let x_src = (in.local.x - in.size.x * 0.5) / max(k, 1e-3) + src_w * 0.5;
            // Ripple: the floor is a disturbed surface, so each row of the
            // mark is pushed sideways by a slow sine — two frequencies,
            // so the wobble never repeats cleanly. Measured in the
            // plane's own units, the waves bunch toward the horizon the
            // way the grid does. Static: the launch window never animates.
            let ripple = src_h * (0.010 * sin(y_src / src_h * 38.0) + 0.006 * sin(y_src / src_h * 91.0 + 1.3));
            let xr = x_src + ripple;
            let inside = y_src <= src_h && x_src >= -src_w * 0.04 && x_src <= src_w * 1.04;
            // v runs backwards: the ground meets the mark at its baseline.
            let v = mix(in.border.w, in.border.y, clamp(y_src / src_h, 0.0, 1.0));
            // Sideways Gaussian blur, both directions: taps along the row
            // weighted by a Gaussian (sigma = 0.4 of the reach), reaching
            // further as the floor comes toward the viewer. Taps outside the ink sample the texture's own
            // transparent margin, so the smear runs off the ends softly
            // (hence `inside` allowing a little past the mark).
            // Explicit LOD, not a derivative: this is non-uniform control
            // flow, and the softening is wanted anyway — the reflection
            // blurs as it comes toward the viewer.
            let lod = clamp(log2(k) * 2.0 + 1.2, 0.0, 3.0);
            let reach = src_w * (0.018 + 0.030 * clamp(y_src / src_h, 0.0, 1.0));
            let du = (in.border.z - in.border.x) / src_w;
            let u0 = in.border.x + xr * du;
            var s = vec4<f32>(0.0);
            var wsum = 0.0;
            for (var i = -6; i <= 6; i = i + 1) {
                let t = f32(i) / 6.0;
                let wt = exp(-t * t / (2.0 * 0.16));
                let tap = textureSampleLevel(tex_l, samp, vec2<f32>(u0 + t * reach * du, v), lod);
                // Premultiplied, so transparent taps don't grey the edges.
                s = s + vec4<f32>(tap.rgb * tap.a, tap.a) * wt;
                wsum = wsum + wt;
            }
            s = s / wsum;
            s = vec4<f32>(s.rgb / max(s.a, 1e-5), s.a);
            // Saturated: the blur greys the mark's blue and red out, and
            // light thrown on a dark floor should read as colour, not as
            // a dimmer copy. Pushed away from its luma, then clamped.
            let luma = dot(s.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
            s = vec4<f32>(clamp(mix(vec3<f32>(luma), s.rgb, 1.8), vec3<f32>(0.0), vec3<f32>(1.0)), s.a);
            let f = clamp(in.local.y / max(in.size.y, 1.0), 0.0, 1.0);
            // Fades IN as well as out: at the horizon itself the
            // projection is barely foreshortened, so a full-strength
            // first row lands as a second copy of the tagline sitting
            // directly under the real one.
            let fade = (1.0 - smoothstep(0.1, 1.0, f)) * smoothstep(0.0, 0.16, f);
            // Broken into bands at the plate's own scanline pitch, so it
            // reads as a disturbed surface rather than a second logo.
            let band = select(0.35, 1.0, fract(in.local.y / 7.0) > 0.42);
            let keep = select(0.0, 1.0, inside);
            let a = s.a * in.color.a * fade * band * keep;
            // Hard light onto the floor: where the reflection is dark it
            // multiplies the plate down, where it is light it screens the
            // plate up — light thrown on the ground rather than a picture
            // laid over it. The plate is sampled right here (it's this
            // renderer's own texture) because blend state can't read the
            // destination. Computed in gamma space, where the mode is
            // defined, then decoded back.
            let puv = (in.screen - u.plate.xy) / max(u.plate.zw, vec2<f32>(1.0));
            let base = pow(textureSampleLevel(tex_p, samp, puv, 0.0).rgb, vec3<f32>(1.0 / 2.2));
            let top = pow(s.rgb, vec3<f32>(1.0 / 2.2));
            let mult = base * top * 2.0;
            let scr = vec3<f32>(1.0) - (vec3<f32>(1.0) - base) * (vec3<f32>(1.0) - (top * 2.0 - vec3<f32>(1.0)));
            let hl = pow(select(scr, mult, top <= vec3<f32>(0.5)), vec3<f32>(2.2));
            return vec4<f32>(hl, a);
        }
        case 12u: {
            // A contact shadow for the standing mark: its own silhouette
            // taken from a coarse mip so the edge is soft, flattened to
            // black. The plate's lit horizon runs straight behind the
            // wordmark, which leaves the metal nothing to sit against —
            // the one surface where the brand book allows the lockup a
            // drop shadow, and it reads as contact with the floor.
            let sh = textureSampleLevel(tex_l, samp, in.uv, in.p0);
            return vec4<f32>(0.0, 0.0, 0.0, sh.a * in.color.a);
        }
        case 13u: {
            // Full-frame overlays for the launch plate. p0 = 0: the
            // Splash card's radial vignette — an ellipse 68% × 56% of the
            // frame centred at (50%, 40%), clear to 36% of its radius,
            // then 0.5 at 76% and 0.8 at the rim (CSS alphas, lifted for
            // linear blending as in mode 11). p0 = 1: the scanline, one
            // logical px lit in every three.
            let c = ui_color(in.color);
            if in.p0 < 0.5 {
                let q = (in.local / max(in.size, vec2<f32>(1.0)) - vec2<f32>(0.5, 0.4))
                    / vec2<f32>(0.68, 0.56);
                let d = length(q);
                var v = mix(0.0, 0.78, smoothstep(0.36, 0.76, d));
                v = select(v, mix(0.78, 0.97, smoothstep(0.76, 1.0, d)), d > 0.76);
                return vec4<f32>(c.rgb, v * c.a);
            }
            let lit = fract(in.local.y / 3.0) < 1.0 / 3.0;
            return vec4<f32>(c.rgb, select(0.0, c.a, lit));
        }
        case 15u: {
            let half = in.size * 0.5;
            let r = clamp(in.p0, 0.0, min(half.x, half.y));
            let d = sd_round_box(in.local - half, half, r);
            // Distance along the 135° gradient line, then which half-period.
            let t = (in.local.x + in.local.y) * 0.70710678;
            let ph = fract(t / max(in.p1, 1.0));
            let w = fwidth(t) / max(in.p1, 1.0);
            let k = smoothstep(0.5 - w, 0.5 + w, ph) * (1.0 - smoothstep(1.0 - w, 1.0 + w, ph));
            let col = ui_color(mix(in.color, in.border, k));
            return vec4<f32>(col.rgb, col.a * cov(d));
        }
        case 17u: { // Single-color interface glyph, sampled from the icon atlas.
            let color = ui_color(in.color);
            return vec4<f32>(color.rgb, th.a * color.a);
        }
        case 14u: {
            let half = in.size * 0.5;
            // Timeline posters meet the rest of the clip at a square edge.
            let poster = in.p1 > 0.5;
            let radius = select(in.p0, 0.0, poster && in.local.x > half.x);
            let r = clamp(radius, 0.0, min(half.x, half.y));
            let d = sd_round_box(in.local - half, half, r);
            // A subtle permanent one-pixel border, independent of hover.
            let edge = cov(d) - cov(d + 1.0);
            let ink = mix(th.rgb, vec3<f32>(1.0), select(0.0, 0.025 * edge, poster));
            return vec4<f32>(ink, th.a * in.color.a * cov(d));
        }
        default: {
            return in.color;
        }
    }
}

@fragment
fn fs_main(in: Out) -> @location(0) vec4<f32> {
    let color = shade(in);
    if in.clip_bounds.z <= 0.0 { return color; }
    let half_size = in.clip_bounds.zw * 0.5;
    let p = in.screen - in.clip_bounds.xy - half_size;
    let top = select(in.clip_radii.x, in.clip_radii.y, p.x > 0.0);
    let bottom = select(in.clip_radii.w, in.clip_radii.z, p.x > 0.0);
    let radius = min(select(top, bottom, p.y > 0.0), min(half_size.x, half_size.y));
    let coverage = cov(sd_round_box(p, half_size, radius));
    return vec4<f32>(color.rgb, color.a * coverage);
}
