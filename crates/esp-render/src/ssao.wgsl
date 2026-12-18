// Screen-space ambient occlusion from the scene depth buffer,
// at half resolution. Positions reconstruct from depth through
// the inverse view-projection (reverse-Z infinite perspective:
// near is 1, far and sky are 0), normals come from position
// derivatives, and a 16-tap hemisphere kernel tests whether
// nearby geometry blocks the sky. This is the contact darkening
// P3D v6 and MSFS get from SSAO: under the wing, around gear,
// panel recesses and building bases stop floating. Baked
// occlusion and the contact ellipse already in the material
// shader stay; this adds the geometry-dependent part.
struct Camera {
    view_projection: mat4x4<f32>,
    inverse_view_projection: mat4x4<f32>,
    sun: vec4<f32>,
    lighting: vec4<f32>,
    clouds: array<vec4<f32>, 3>,
    world: vec4<f32>,
    previous_view_projection: mat4x4<f32>,
    previous_world: vec4<f32>,
    temporal: vec4<f32>,
    moon: vec4<f32>,
    rain: vec4<f32>,
    ground: vec4<f32>,
    spotlights: array<mat4x4<f32>, 8>,
    photo: vec4<f32>,
    photo2: vec4<f32>,
    interact: vec4<f32>,
    interact2: vec4<f32>,
    cloud_style: array<vec4<f32>, 3>,
    rain2: vec4<f32>,
    gi_sky: vec4<f32>,
    gi_ground: vec4<f32>,
    shadow_view_projection: mat4x4<f32>,
    shadow: vec4<f32>,
    effects: vec4<f32>,
}
@group(0) @binding(0) var<uniform> camera: Camera;
@group(1) @binding(0) var depth_texture: texture_depth_2d;
// Full-resolution texel size, kernel rotation seed, unused.
@group(1) @binding(1) var<uniform> ssao_params: vec4<f32>;

struct SsaoOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex fn vs_ssao(@builtin(vertex_index) index: u32) -> SsaoOutput {
    let corners = array(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    var out: SsaoOutput;
    out.position = vec4(corners[index], 0.0, 1.0);
    out.uv = corners[index] * vec2(0.5, -0.5) + 0.5;
    return out;
}

fn scene_position(uv: vec2<f32>) -> vec3<f32> {
    let dims = vec2<f32>(textureDimensions(depth_texture));
    let coord = vec2<i32>(clamp(uv, vec2(0.0), vec2(1.0)) * dims);
    let depth = textureLoad(depth_texture, coord, 0);
    if depth <= 0.000001 {
        return vec3(0.0);
    }
    let ndc = vec3(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth);
    let projected = camera.inverse_view_projection * vec4(ndc, 1.0);
    return projected.xyz / projected.w;
}

fn ssao_hash(p: vec2<f32>) -> f32 {
    var q = fract(vec3(p.xyx) * 0.1031);
    q += vec3(dot(q, q.yzx + vec3(33.33)));
    return fract((q.x + q.y) * q.z);
}

@fragment fn fs_ssao(input: SsaoOutput) -> @location(0) vec4<f32> {
    let position = scene_position(input.uv);
    let distance = length(position);
    if distance < 0.01 || distance > 4000.0 {
        return vec4(1.0);
    }
    // Normal from depth derivatives. Half resolution makes the
    // derivative span two full-res pixels, which smooths panel
    // edges a little; the composite blur hides the rest.
    let dx = dpdx(position);
    let dy = dpdy(position);
    var normal = normalize(cross(dy, dx));
    if dot(normal, position) > 0.0 {
        normal = -normal;
    }
    // Radius grows with distance so the same kernel occludes a
    // cockpit recess at half a metre and a wing root at forty.
    let radius = clamp(distance * 0.022, 0.12, 2.2);
    let angle = ssao_hash(floor(input.position.xy) + ssao_params.z) * 6.2831853;
    let random = vec3(cos(angle), sin(angle), 0.0);
    // Tangent frame around the normal, rotated per pixel so the
    // kernel does not band; temporal blending and the half-res
    // composite average the noise down.
    var tangent = random - normal * dot(random, normal);
    if dot(tangent, tangent) < 0.001 {
        tangent = vec3(1.0, 0.0, 0.0) - normal * normal.x;
    }
    tangent = normalize(tangent);
    let bitangent = cross(normal, tangent);
    var occlusion = 0.0;
    for (var i = 0; i < 16; i += 1) {
        let fi = f32(i);
        // Hemisphere directions clustered toward the centre,
        // the classic kernel distribution.
        let phi = fi * 2.399963 + angle;
        let z = (fi + 0.5) / 16.0;
        let r = sqrt(max(1.0 - z * z, 0.0));
        let scale = mix(0.1, 1.0, (fi / 16.0) * (fi / 16.0));
        let dir = tangent * (cos(phi) * r) + bitangent * (sin(phi) * r)
            + normal * z;
        let sample_pos = position + dir * radius * scale;
        let clip = camera.view_projection * vec4(sample_pos, 1.0);
        if clip.w <= 0.0 {
            continue;
        }
        let sample_uv = vec2(
            clip.x / clip.w * 0.5 + 0.5,
            0.5 - clip.y / clip.w * 0.5);
        if sample_uv.x < 0.0 || sample_uv.x > 1.0
            || sample_uv.y < 0.0 || sample_uv.y > 1.0 {
            continue;
        }
        let scene_pos = scene_position(sample_uv);
        let scene_distance = length(scene_pos);
        if scene_distance < 0.01 {
            continue;
        }
        // Occluded when real geometry sits between the camera
        // and the kernel sample, within the kernel's reach so
        // distant walls do not darken the whole frame.
        let range = smoothstep(radius * 2.5, radius * 0.5,
            abs(distance - scene_distance));
        let bias = 0.015 + radius * 0.02;
        if scene_distance < length(sample_pos) - bias {
            occlusion += range;
        }
    }
    let ao = clamp(1.0 - occlusion / 16.0, 0.0, 1.0);
    return vec4(vec3(ao), 1.0);
}
