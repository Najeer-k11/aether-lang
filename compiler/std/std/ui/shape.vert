#version 450
// One rectangle for each shape, a little larger than the shape itself, so
// that there is room for smooth edges, and without the part outside of `clip`.
layout(location = 0) in vec4 place;   // x, y, width, height; for a line: from, to
layout(location = 1) in vec4 color;
layout(location = 2) in vec4 edge;    // the color of the border; for a glyph: its place in the atlas; for a picture: the part of it; for glass: see shape.frag
layout(location = 3) in vec4 form;    // radius, border, blur, kind (0 box, 1 line, 2 glyph, 3 picture, 4 glass, 5 and 6 blurring)
layout(location = 4) in vec4 clip;    // left, top, right, bottom

layout(set = 1, binding = 0) uniform Frame { vec2 size; float scale; float unused; };

layout(location = 0) out vec2 at;
layout(location = 1) flat out vec4 out_place;
layout(location = 2) flat out vec4 out_color;
layout(location = 3) flat out vec4 out_edge;
layout(location = 4) flat out vec4 out_form;
layout(location = 5) flat out float out_scale;

void main() {
    vec2 low = place.xy, high = place.xy + place.zw;
    float more = form.z + 1.0 / scale;
    if (form.w >= 2.0) more = 0.0;
    if (form.w == 1.0) {
        low = min(place.xy, place.zw);
        high = max(place.xy, place.zw);
        more += form.y / 2.0;
    }
    vec2 corner = vec2(gl_VertexIndex & 1, gl_VertexIndex >> 1);
    at = clamp(mix(low - more, high + more, corner), clip.xy, clip.zw);
    gl_Position = vec4(at.x / size.x * 2.0 - 1.0, 1.0 - at.y / size.y * 2.0, 0.0, 1.0);
    out_place = place;
    out_color = color;
    out_edge = edge;
    out_form = form;
    out_scale = scale;
}
