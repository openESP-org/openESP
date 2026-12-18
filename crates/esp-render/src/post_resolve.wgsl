
struct PostOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex fn vs_post(@builtin(vertex_index) index: u32) -> PostOutput {
    let corners = array(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    var out: PostOutput;
    out.position = vec4(corners[index], 0.0, 1.0);
    out.uv = corners[index] * vec2(0.5, -0.5) + 0.5;
    return out;
}

struct PostFragment {
    @location(0) display: vec4<f32>,
    @location(1) history: vec4<f32>,
}

@fragment fn fs_post(input: PostOutput) -> PostFragment {
    let texel = post_params.yz;
    let current = textureSample(scene_texture, post_sampler, input.uv).rgb;
    var blended = current;
    let weight = post_params.x;
    if weight > 0.001 {
        // Neighbourhood clamp: history may only contribute colours
        // the current frame already has nearby. This is what stops
        // ghost trails behind moving geometry when there are no
        // motion vectors to reproject with yet.
        var low = current;
        var high = current;
        for (var y = -1; y <= 1; y += 1) {
            for (var x = -1; x <= 1; x += 1) {
                if x == 0 && y == 0 { continue; }
                let sample = textureSample(
                    scene_texture, post_sampler,
                    input.uv + vec2(f32(x), f32(y)) * texel).rgb;
                low = min(low, sample);
                high = max(high, sample);
            }
        }
        // Widen the box a little: a strict clamp flickers on
        // specular sparkle and cloud edges.
        let centre = (low + high) * 0.5;
        let extent = (high - low) * 0.5 * 1.25 + vec3(0.004);
        let history = textureSample(history_texture, post_sampler, input.uv).rgb;
        let clamped = clamp(history, centre - extent, centre + extent);
        blended = mix(current, clamped, weight);
    }
    // SSAO and bloom apply to the display frame only, never to
    // history, or occlusion and glow would accumulate through
    // the temporal blend. AO is luminance-gated: it occludes
    // ambient gathering, so sunlit and lamp-lit pixels keep
    // their light while contact areas darken.
    let ao = textureSample(ao_texture, post_sampler, input.uv).r;
    let luminance = dot(blended, vec3(0.2126, 0.7152, 0.0722));
    let gate = 1.0 / (1.0 + luminance * 1.4);
    var display = blended
        * (1.0 - (1.0 - ao) * post_params2.x * gate);
    display += textureSample(bloom_texture, post_sampler, input.uv).rgb
        * post_params.w;
    var out: PostFragment;
    out.display = vec4(photo_grade_apply(display), 1.0);
    out.history = vec4(blended, 1.0);
    return out;
}
