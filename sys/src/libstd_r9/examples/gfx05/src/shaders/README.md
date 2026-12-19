# GFX-05's shaders

`triangle.vert` and `triangle.frag` are the sources; the `.spv` beside them
is what the program embeds, compiled on the host with the flake's own
glslang:

    nix shell --inputs-from . nixpkgs#glslang --command \
        sh -c 'cd sys/src/libstd_r9/examples/gfx05/src/shaders &&
               glslang -V --target-env vulkan1.1 triangle.vert -o triangle.vert.spv &&
               glslang -V --target-env vulkan1.1 triangle.frag -o triangle.frag.spv'

Vulkan GLSL, SPIR-V 1.1 as glslang emits it for a Vulkan 1.1 target: the
instance asks for Vulkan 1.1, the least the host accepts for Venus, and
everything the frame uses is Vulkan 1.0.
