// A post pass (slot "post"): blends toward grey by the mod's shader parameter 0 (`SetShaderParam { index: 0 }`).
fn avenue_post(uv: vec2<f32>, color: vec4<f32>, depth: f32, f: Frame) -> vec4<f32> {
    let amount = clamp(f.params[0].x, 0.0, 1.0);
    let grey = dot(color.rgb, vec3<f32>(0.299, 0.587, 0.114));
    return vec4<f32>(mix(color.rgb, vec3<f32>(grey), amount), color.a);
}
