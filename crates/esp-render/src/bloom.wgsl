// HDR bloom pyramid. The first downsample extracts highlights
// above a soft threshold; later levels just blur. Scene alpha
// above 1 encodes the authored specular bloom floor of the
// material that wrote the pixel (aircraft.wgsl), and a higher
// floor lowers the extraction threshold, so authored paint
// specular blooms before matte surfaces at the same luminance.
// Upsampling adds each level back into the next with a tent
// filter, the standard pyramid that gives lamps and sun glints
// a wide soft skirt without a huge kernel at full resolution.
@group(0) @binding(0) var source_texture: texture_2d<f32>;
@group(0) @binding(1) var bloom_sampler: sampler;
// Source texel size, threshold (0 disables extraction), unused.
@group(0) @binding(2) var<uniform> bloom_params: vec4<f32>;

struct BloomOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex fn vs_bloom(@builtin(vertex_index) index: u32) -> BloomOutput {
    let corners = array(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    var out: BloomOutput;
    out.position = vec4(corners[index], 0.0, 1.0);
    out.uv = corners[index] * vec2(0.5, -0.5) + 0.5;
    return out;
}

fn extract(colour: vec4<f32>) -> vec3<f32> {
    let threshold = bloom_params.z;
    if threshold <= 0.0 {
        return colour.rgb;
    }
    let floor_boost = clamp(colour.a - 1.0, 0.0, 1.0);
    let knee = 0.45;
    let effective = threshold * (1.0 - 0.55 * floor_boost);
    let luminance = dot(colour.rgb, vec3(0.2126, 0.7152, 0.0722));
    let soft = clamp((luminance - effective + knee) / (2.0 * knee), 0.0, 1.0);
    let weight = soft * soft * clamp(
        (luminance - effective) / max(luminance, 0.0001), 0.0, 1.0);
    return colour.rgb * weight;
}

@fragment fn fs_down(input: BloomOutput) -> @location(0) vec4<f32> {
    let texel = bloom_params.xy;
    // Four bilinear taps at the half-texel offsets average a
    // 4x4 footprint. On the extraction pass each tap is
    // Karis-weighted so one firefly pixel cannot dominate the
    // pyramid and pulse as it moves.
    var sum = vec3(0.0);
    var total = 0.0;
    for (var y = -1; y <= 1; y += 2) {
        for (var x = -1; x <= 1; x += 2) {
            let sample = textureSample(source_texture, bloom_sampler,
                input.uv + vec2(f32(x), f32(y)) * texel);
            let colour = extract(sample);
            var weight = 1.0;
            if bloom_params.z > 0.0 {
                weight = 1.0 / (1.0 + dot(colour, vec3(0.2126, 0.7152, 0.0722)));
            }
            sum += colour * weight;
            total += weight;
        }
    }
    return vec4(sum / total, 1.0);
}

@fragment fn fs_up(input: BloomOutput) -> @location(0) vec4<f32> {
    let texel = bloom_params.xy;
    var sum = textureSample(source_texture, bloom_sampler, input.uv).rgb * 4.0;
    sum += textureSample(source_texture, bloom_sampler,
        input.uv + vec2(-texel.x, 0.0)).rgb * 2.0;
    sum += textureSample(source_texture, bloom_sampler,
        input.uv + vec2(texel.x, 0.0)).rgb * 2.0;
    sum += textureSample(source_texture, bloom_sampler,
        input.uv + vec2(0.0, -texel.y)).rgb * 2.0;
    sum += textureSample(source_texture, bloom_sampler,
        input.uv + vec2(0.0, texel.y)).rgb * 2.0;
    sum += textureSample(source_texture, bloom_sampler,
        input.uv + vec2(-texel.x, -texel.y)).rgb;
    sum += textureSample(source_texture, bloom_sampler,
        input.uv + vec2(texel.x, -texel.y)).rgb;
    sum += textureSample(source_texture, bloom_sampler,
        input.uv + vec2(-texel.x, texel.y)).rgb;
    sum += textureSample(source_texture, bloom_sampler,
        input.uv + vec2(texel.x, texel.y)).rgb;
    return vec4(sum / 16.0, 1.0);
}
