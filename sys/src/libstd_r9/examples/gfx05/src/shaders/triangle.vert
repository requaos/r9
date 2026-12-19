#version 450
#pragma shader_stage(vertex)

// GFX-05's triangle: three vertices about the centre, each its own colour,
// so the centroid — the image's centre pixel — is their average.  Nothing
// is read from a vertex buffer: the index picks the vertex.
const vec2 POSITIONS[3] = vec2[3](
    vec2(0.0, -0.7),
    vec2(0.60621778, 0.35),
    vec2(-0.60621778, 0.35)
);
const vec3 COLOURS[3] = vec3[3](
    vec3(1.0, 0.2, 0.2),
    vec3(0.2, 1.0, 0.3),
    vec3(0.2, 0.2, 1.0)
);

layout(location = 0) out vec3 colour;

void main()
{
    gl_Position = vec4(POSITIONS[gl_VertexIndex], 0.0, 1.0);
    colour = COLOURS[gl_VertexIndex];
}
