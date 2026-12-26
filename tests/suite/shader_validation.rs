//! Offline GLSL shader validation via `naga` (AST parse + full type/IR validation) and
//! 1:1 uniform binding audit between `rust/src/gpu_renderer/shaders/*.{vert,frag}` and `targets.rs`.

use std::collections::BTreeSet;
use std::fs;

use n3k0_studio::gpu_renderer::shaders;

/// Rewrites an OpenGL 330 / GLES 300 shader body into Vulkan-style GLSL 450 so `naga::front::glsl`
/// can parse and run full type/control-flow/IR validation without an OpenGL context.
fn lift_opengl_shader_to_naga_glsl450(src: &str, stage: naga::ShaderStage) -> String {
    let mut header = String::from("#version 450\nprecision highp float;\n");
    let mut uniforms = Vec::new();
    let mut body = Vec::new();
    let mut in_loc = 0usize;
    let mut out_loc = 0usize;

    for raw_line in src.lines() {
        let trimmed = raw_line.trim();
        if let Some(rest) = trimmed.strip_prefix("uniform ") {
            uniforms.push(format!("    {rest}"));
            continue;
        }
        if trimmed.starts_with("in ") && trimmed.ends_with(';') {
            body.push(format!("layout(location = {in_loc}) {trimmed}"));
            in_loc += 1;
            continue;
        }
        if trimmed.starts_with("out ") && trimmed.ends_with(';') {
            body.push(format!("layout(location = {out_loc}) {trimmed}"));
            out_loc += 1;
            continue;
        }
        let line = if stage == naga::ShaderStage::Vertex {
            raw_line.replace("gl_VertexID", "gl_VertexIndex")
        } else {
            raw_line.to_string()
        };
        body.push(line);
    }

    if !uniforms.is_empty() {
        header.push_str("layout(set = 0, binding = 0) uniform N3k0Uniforms {\n");
        for u in uniforms {
            header.push_str(&u);
            header.push('\n');
        }
        header.push_str("};\n");
    }
    for l in body {
        header.push_str(&l);
        header.push('\n');
    }
    header
}

fn extract_shader_uniforms(src: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in src.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("uniform ") {
            let decl = rest.trim_end_matches(';').trim();
            if let Some(name_part) = decl.split_whitespace().last() {
                let name = name_part.split('[').next().unwrap_or(name_part);
                out.insert(name.to_string());
            }
        }
    }
    out
}

fn assert_gles300_portable(name: &str, src: &str) {
    for (idx, line) in src.lines().enumerate() {
        let code = line.split("//").next().unwrap_or(line);
        assert!(
            !code.contains("double ") && !code.contains("dvec"),
            "{name}:{}: `double` is unsupported in GLSL ES 3.00",
            idx + 1
        );
        // GLSL ES 3.00 forbids `1.0f` float suffixes
        let bytes = code.as_bytes();
        for i in 1..bytes.len() {
            if (bytes[i] == b'f' || bytes[i] == b'F')
                && bytes[i - 1].is_ascii_digit()
                && !bytes.get(i + 1).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
            {
                // Ignore hex literals like 0x0f
                let before = &code[..i];
                if !before.ends_with("0x") && !before.ends_with("0X") {
                    panic!(
                        "{name}:{}: float literal suffix `f` is invalid in GLSL ES 3.00: `{code}`",
                        idx + 1
                    );
                }
            }
        }
    }
}

fn validate_shader_with_naga(name: &str, src: &str, stage: naga::ShaderStage) {
    assert_gles300_portable(name, src);
    let lifted = lift_opengl_shader_to_naga_glsl450(src, stage);
    let mut frontend = naga::front::glsl::Frontend::default();
    let opts = naga::front::glsl::Options::from(stage);
    let module = frontend.parse(&opts, &lifted).unwrap_or_else(|errs| {
        panic!("naga GLSL parse failed for {name}:\n{errs:?}\n--- source ---\n{lifted}");
    });
    let mut validator = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    );
    validator.validate(&module).unwrap_or_else(|err| {
        panic!("naga IR validation failed for {name}: {err:?}");
    });
}

fn extract_targets_struct_fields(targets_src: &str, struct_name: &str) -> BTreeSet<String> {
    let needle = format!("pub(crate) struct {struct_name} {{");
    let start = targets_src
        .find(&needle)
        .unwrap_or_else(|| panic!("missing struct {struct_name} in targets.rs"));
    let tail = &targets_src[start + needle.len()..];
    let end = tail
        .find('}')
        .unwrap_or_else(|| panic!("unterminated struct {struct_name} in targets.rs"));
    let mut fields = BTreeSet::new();
    for line in tail[..end].lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("pub ") {
            if let Some(name) = rest.split(':').next() {
                fields.insert(name.trim().to_string());
            }
        }
    }
    fields
}

#[test]
fn all_gpu_shaders_compile_under_naga_and_match_targets_uniforms() {
    validate_shader_with_naga("fullscreen.vert", shaders::FULLSCREEN_VS, naga::ShaderStage::Vertex);

    let targets_src = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/rust/src/gpu_renderer/targets.rs"
    ))
    .expect("read targets.rs");

    let frag_cases: &[(&str, &str, &str)] = &[
        ("atmosphere.frag", shaders::ATMOSPHERE_FS, "AtmoUniforms"),
        ("vocal_core.frag", shaders::VOCAL_CORE_FS, "CoreUniforms"),
        ("pitch_ribbon.frag", shaders::PITCH_RIBBON_FS, "RibbonUniforms"),
        ("vocal_sky.frag", shaders::VOCAL_SKY_FS, "SkyUniforms"),
        ("overlay.frag", shaders::OVERLAY_FS, "OverlayUniforms"),
    ];

    for &(name, src, struct_name) in frag_cases {
        validate_shader_with_naga(name, src, naga::ShaderStage::Fragment);
        assert!(
            !src.contains("u_accent"),
            "{name} still references retired `u_accent` — spectrum must come from CPU-resolved u_ca/u_cb/u_cc"
        );
        let glsl_uniforms = extract_shader_uniforms(src);
        let rust_uniforms = extract_targets_struct_fields(&targets_src, struct_name);
        assert_eq!(
            glsl_uniforms, rust_uniforms,
            "uniform mismatch between {name} and {struct_name}"
        );
    }
}
