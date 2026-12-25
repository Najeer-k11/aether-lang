#version 450
layout(location = 0) in vec2 at;
layout(location = 1) flat in vec4 place;
layout(location = 2) flat in vec4 color;
layout(location = 3) flat in vec4 edge;
layout(location = 4) flat in vec4 form;
layout(location = 5) flat in float scale;

// All glyphs, in pixels of the display
layout(set = 2, binding = 0) uniform sampler2D atlas;
// The picture that is being drawn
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

void main() {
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
