#version 450
layout(location = 0) in vec2 at;
layout(location = 1) flat in vec4 place;
layout(location = 2) flat in vec4 color;
layout(location = 3) flat in vec4 edge;
layout(location = 4) flat in vec4 form;
layout(location = 5) flat in float scale;

// All glyphs, in pixels of the display. For glass, what is behind it
layout(set = 2, binding = 0) uniform sampler2D atlas;
// The picture that is being drawn. For glass, what is behind it, blurred
layout(set = 2, binding = 1) uniform sampler2D picture;

layout(location = 0) out vec4 result;

// How far a point is outside of a box with round corners; negative inside
float outside_box(vec2 p, vec2 extent, float radius) {
    vec2 q = abs(p) - extent + radius;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;
}

float outside_line(vec2 p, vec2 a, vec2 b) {
    vec2 along = b - a;
    float t = clamp(dot(p - a, along) / max(dot(along, along), 1e-6), 0.0, 1.0);
    return length(p - a - along * t);
}

// How much of a pixel is covered
float cover(float outside) { return clamp(0.5 - outside * scale, 0.0, 1.0); }

vec4 premultiplied(vec4 c) { return vec4(c.rgb * c.a, c.a); }

// Blurring goes down to smaller and smaller pictures, and up again. Each step
// only looks at a few points, but together they reach far ("dual Kawase").
vec4 smaller(vec2 p, vec2 step) {
    vec4 sum = textureLod(picture, p, 0.0) * 4.0;
    sum += textureLod(picture, p + step, 0.0) + textureLod(picture, p - step, 0.0);
    sum += textureLod(picture, p + vec2(step.x, -step.y), 0.0) + textureLod(picture, p + vec2(-step.x, step.y), 0.0);
    return sum / 8.0;
}

vec4 larger(vec2 p, vec2 step) {
    vec4 sum = textureLod(picture, p + vec2(step.x * 2.0, 0.0), 0.0) + textureLod(picture, p - vec2(step.x * 2.0, 0.0), 0.0);
    sum += textureLod(picture, p + vec2(0.0, step.y * 2.0), 0.0) + textureLod(picture, p - vec2(0.0, step.y * 2.0), 0.0);
    sum += 2.0 * (textureLod(picture, p + step, 0.0) + textureLod(picture, p - step, 0.0));
    sum += 2.0 * (textureLod(picture, p + vec2(step.x, -step.y), 0.0) + textureLod(picture, p + vec2(-step.x, step.y), 0.0));
    return sum / 12.0;
}

// What is behind glass: `clear` is how much of it isn't blurred.
vec3 behind(vec2 p, float clear) {
    if (p.x < edge.x) p.x = 2.0 * edge.x - p.x;
    p *= edge.yz;
    vec3 soft = textureLod(picture, p, 0.0).rgb;
    if (clear <= 0.0) return soft;
    // Not quite sharp, or letters would look like scratches
    vec2 a = edge.yz * vec2(1.2, 3.1), b = edge.yz * vec2(3.1, -1.2);
    vec3 sharp = textureLod(atlas, p + a, 0.0).rgb + textureLod(atlas, p - a, 0.0).rgb + textureLod(atlas, p + b, 0.0).rgb + textureLod(atlas, p - b, 0.0).rgb;
    return mix(soft, sharp / 4.0, clear);
}

// Glass. `edge` is where it mirrors what is on the right (or less than 0), one
// part of the width and of the height of the window, and how visible it is.
// The border of `form` is how wide the round rim is, which bends the light like
// a lens. For glass, `atlas` is what is behind it, not blurred.
vec4 glass() {
    vec2 extent = place.zw / 2.0;
    vec2 p = at - place.xy - extent;
    float radius = min(form.x, min(extent.x, extent.y));
    float d = outside_box(p, extent, radius);
    // The way to the nearest edge
    vec2 q = abs(p) - extent + radius;
    vec2 way = (min(q.x, q.y) > 0.0 ? normalize(q) : q.x > q.y ? vec2(1.0, 0.0) : vec2(0.0, 1.0)) * vec2(p.x < 0.0 ? -1.0 : 1.0, p.y < 0.0 ? -1.0 : 1.0);

    // The glass is flat inside and gets round towards the edge. There it shows
    // what is further inside, like a lens.
    float bent = form.y > 0.0 ? pow(max(1.0 + d / (form.y * 8.0), 0.0), 8.0) : 0.0;
    vec3 light = behind(at - way * bent * form.y * 2.4, 0.5 * smoothstep(0.15, 0.85, bent));

    // Blurring makes colors dull, so they get stronger again, and dark ones darker.
    light = max(mix(vec3(dot(light, vec3(0.299, 0.587, 0.114))), light, 1.8), 0.0);
    light = mix(light, light * light, 0.45);
    light = mix(light, color.rgb, color.a * (1.0 - 0.5 * bent));
    light = mix(light, vec3(0.96, 0.98, 1.0), 0.06);

    // The edge shines where it faces the light at the top left, and where that
    // leaves the glass on the other side. The other two corners stay dark.
    float shine = 1.0 - sqrt(1.0 - min(abs(dot(way, vec2(0.7071))), 1.0));
    float side = dot(way, vec2(0.7071)) < 0.0 ? 1.0 : 0.65;
    light += shine * side * (0.55 * cover(-d - 1.2) + 0.16 * bent * bent * bent) + 0.05 * cover(-d - 1.2);
    // A little noise, because soft changes would show steps
    light += (fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715)))) - 0.5) / 160.0;
    return vec4(clamp(light, 0.0, 1.0), 1.0) * cover(d) * edge.w;
}

void main() {
    if (form.w == 4.0) { result = glass(); return; }
    if (form.w == 5.0) { result = vec4(smaller(at, edge.xy).rgb, 1.0); return; }
    if (form.w == 6.0) { result = vec4(larger(at, edge.xy).rgb, 1.0); return; }
    if (form.w == 2.0) {
        vec4 glyph = texelFetch(atlas, ivec2(edge.xy + (at - place.xy) * scale), 0);
        // Colored pictures, such as emoji, keep their colors.
        result = form.x == 1.0 ? glyph * color.a : premultiplied(color) * glyph.a;
        return;
    }
    if (form.w == 1.0) {
        result = premultiplied(color) * cover(outside_line(at, place.xy, place.zw) - form.y / 2.0);
        return;
    }
    vec2 extent = place.zw / 2.0;
    if (form.w == 3.0) {
        // Its colors are multiplied by their alpha already.
        result = texture(picture, edge.xy + (at - place.xy) / place.zw * edge.zw) * color.a;
        if (form.x > 0.0) result *= cover(outside_box(at - place.xy - extent, extent, min(form.x, min(extent.x, extent.y))));
        return;
    }
    float radius = min(form.x, min(extent.x, extent.y));
    float d = outside_box(at - place.xy - extent, extent, radius);
    if (form.z > 0.0) {
        result = premultiplied(color) * (1.0 - smoothstep(-form.z, form.z, d));
        return;
    }
    vec4 fill = premultiplied(color);
    if (form.y > 0.0) fill = mix(premultiplied(edge), fill, cover(d + form.y));
    result = fill * cover(d);
}
