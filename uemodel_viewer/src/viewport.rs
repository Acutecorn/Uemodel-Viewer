//! Orbit camera and OpenGL renderer for the 3D view.

use crate::{
    assets::Channels,
    console,
    uemodel::Model,
};
use eframe::glow::{self, HasContext};
use glam::{Mat4, Quat, Vec3};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

/// Unreal (Z up, left handed) to OpenGL (Y up, right handed).
/// Swapping Y and Z does both, and leaves the character facing +Z.
fn to_view(p: [f32; 3]) -> Vec3 {
    Vec3::new(p[0], p[2], p[1])
}

#[derive(Clone, Copy)]
pub struct Camera {
    yaw: f32,
    pitch: f32,
    distance: f32,
    target: Vec3,
    radius: f32,
}

const FOV_Y: f32 = 35.0 * std::f32::consts::PI / 180.0;

impl Default for Camera {
    fn default() -> Self {
        Self { yaw: 0.0, pitch: 0.0, distance: 300.0, target: Vec3::ZERO, radius: 100.0 }
    }
}

impl Camera {
    /// Frame all the points, looking from the front.
    pub fn fit<'a>(points: impl Iterator<Item = &'a [f32; 3]>, aspect: f32) -> Self {
        let mut min = Vec3::splat(f32::MAX);
        let mut max = Vec3::splat(f32::MIN);
        for &p in points {
            min = min.min(to_view(p));
            max = max.max(to_view(p));
        }
        let size = max - min;
        let half_tan = (FOV_Y * 0.5).tan();
        let for_height = size.y * 0.5 / half_tan;
        let for_width = size.x.max(size.z) * 0.5 / (half_tan * aspect.max(0.1));
        Self {
            yaw: 0.0,
            pitch: 0.0,
            distance: (for_height.max(for_width) * 1.12 + size.z * 0.5).max(0.01),
            target: (min + max) * 0.5,
            radius: (size.length() * 0.5).max(0.01),
        }
    }

    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx * 0.008;
        self.pitch = (self.pitch + dy * 0.008).clamp(-1.54, 1.54);
    }

    /// Move the target so the model follows the cursor.
    pub fn pan(&mut self, dx: f32, dy: f32, viewport_height: f32) {
        let units_per_point = 2.0 * self.distance * (FOV_Y * 0.5).tan() / viewport_height.max(1.0);
        let rotation = self.rotation();
        self.target += rotation * Vec3::new(-dx, dy, 0.0) * units_per_point;
    }

    /// Positive scroll moves closer.
    pub fn zoom(&mut self, scroll: f32) {
        self.distance = (self.distance * (-scroll * 0.0015).exp()).clamp(self.radius * 0.02, self.radius * 20.0);
    }

    fn rotation(&self) -> Quat {
        Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(-self.pitch)
    }

    fn eye(&self) -> Vec3 {
        self.target + self.rotation() * Vec3::new(0.0, 0.0, self.distance)
    }

    pub fn view_projection(&self, aspect: f32) -> Mat4 {
        let near = (self.distance - self.radius * 3.0).max(self.radius * 0.005);
        let far = self.distance + self.radius * 12.0;
        let view = Mat4::from_translation(Vec3::new(0.0, 0.0, -self.distance))
            * Mat4::from_quat(self.rotation().inverse())
            * Mat4::from_translation(-self.target);
        Mat4::perspective_rh_gl(FOV_Y, aspect, near, far) * view
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Shading {
    Textured,
    Solid,
    Normals,
    UvChecker,
    VertexColor,
    Occlusion,
    Roughness,
    Metallic,
}

impl Shading {
    pub const ALL: [Shading; 8] = [
        Self::Textured,
        Self::Solid,
        Self::Normals,
        Self::UvChecker,
        Self::VertexColor,
        Self::Occlusion,
        Self::Roughness,
        Self::Metallic,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Textured => "Textured",
            Self::Solid => "Solid",
            Self::Normals => "Normals",
            Self::UvChecker => "UV checker",
            Self::VertexColor => "Vertex colors",
            Self::Occlusion => "Occlusion",
            Self::Roughness => "Roughness",
            Self::Metallic => "Metallic",
        }
    }
}

/// Shader mode for the grid, wireframe and skeleton, after the `Shading` ones.
const FLAT: i32 = 8;

#[derive(Clone, Copy)]
pub struct Options {
    pub shading: Shading,
    pub wireframe: bool,
    pub grid: bool,
    pub skeleton: bool,
    pub normal_maps: bool,
    pub packed_maps: bool,
    pub background: [f32; 3],
    pub preserve_backdrop: bool,
    pub cull_backfaces: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { preserve_backdrop: false, shading: Shading::Textured, wireframe: false, grid: true, skeleton: false, normal_maps: true, packed_maps: true, background: [0.105, 0.115, 0.13], cull_backfaces: false }
    }
}

/// How to draw one material section this frame.
#[derive(Clone)]
pub struct DrawSection {
    pub first_index: usize,
    pub index_count: usize,
    pub tint: [f32; 3],
    pub color_map: Option<PathBuf>,
    pub normal_map: Option<PathBuf>,
    pub packed_map: Option<PathBuf>,
    pub channels: Channels,
    pub alpha_cutout: bool,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    color: [u8; 4],
}

struct Buffer {
    vao: glow::VertexArray,
    vbo: glow::Buffer,
    ebo: Option<glow::Buffer>,
    count: i32,
}

pub struct Renderer {
    program: glow::Program,
    mesh: Option<Buffer>,
    grid: Option<Buffer>,
    skeleton: Option<Buffer>,
    /// `None` records a texture that failed to load, so it is not retried every frame.
    textures: HashMap<PathBuf, Option<glow::Texture>>,
}

const VERTEX_SHADER: &str = r#"#version 330 core
layout(location = 0) in vec3 a_position;
layout(location = 1) in vec3 a_normal;
layout(location = 2) in vec2 a_uv;
layout(location = 3) in vec4 a_color;
uniform mat4 u_view_projection;
out vec3 v_position;
out vec3 v_normal;
out vec2 v_uv;
out vec4 v_color;
void main() {
    v_position = a_position;
    v_normal = a_normal;
    v_uv = a_uv;
    v_color = a_color;
    gl_Position = u_view_projection * vec4(a_position, 1.0);
}
"#;

const FRAGMENT_SHADER: &str = r#"#version 330 core
in vec3 v_position;
in vec3 v_normal;
in vec2 v_uv;
in vec4 v_color;
out vec4 o_color;
uniform int u_mode;            // 0 textured, 1 solid, 2 normals, 3 uv checker, 4 vertex color,
                               // 5 occlusion, 6 roughness, 7 metallic, 8 flat
uniform vec3 u_tint;
uniform vec3 u_eye;
uniform sampler2D u_color_map;
uniform sampler2D u_normal_map;
uniform sampler2D u_packed_map;
uniform bool u_has_packed_map;
uniform ivec3 u_channels;      // occlusion, roughness, metallic; -1 is none
uniform int u_emission;
uniform vec3 u_emission_tint;
uniform int u_scatter;         // channel of the subsurface mask; -1 is none
uniform bool u_has_color_map;
uniform bool u_has_normal_map;
uniform bool u_alpha_cutout;

// Tangent frame from screen-space derivatives. Unreal normal maps point
// green towards +V, which is what this frame produces.
vec3 apply_normal_map(vec3 n) {
    vec3 dp1 = dFdx(v_position), dp2 = dFdy(v_position);
    vec2 duv1 = dFdx(v_uv), duv2 = dFdy(v_uv);
    vec3 dp2perp = cross(dp2, n), dp1perp = cross(n, dp1);
    vec3 t = dp2perp * duv1.x + dp1perp * duv2.x;
    vec3 b = dp2perp * duv1.y + dp1perp * duv2.y;
    float len = max(dot(t, t), dot(b, b));
    if (len <= 0.0) return n;
    vec2 xy = texture(u_normal_map, v_uv).rg * 2.0 - 1.0;
    float z = sqrt(max(1.0 - dot(xy, xy), 0.0));  // BC5 exports may lack blue
    float s = inversesqrt(len);
    return normalize(t * s * xy.x + b * s * xy.y + n * z);
}

// Lighting for materials with a packed map. `env` stands in for reflections,
// so that metals are not simply black.
vec3 shade_packed(vec3 base, vec3 n, vec3 view, vec3 key, float ambient, float ao, float rough, float metal) {
    float ndl = max(dot(n, key), 0.0);
    float ndv = max(dot(n, view), 0.001);
    vec3 h = normalize(key + view);
    float ndh = max(dot(n, h), 0.0);
    float a = max(rough * rough, 0.05);
    float d = ndh * ndh * (a * a - 1.0) + 1.0;
    float k = a * 0.5;
    float vis = 0.25 / ((ndl * (1.0 - k) + k) * (ndv * (1.0 - k) + k));
    vec3 f0 = mix(vec3(0.04), base, metal);
    vec3 fresnel = f0 + (1.0 - f0) * pow(1.0 - max(dot(view, h), 0.0), 5.0);
    vec3 spec = min(a * a / (d * d) * vis * fresnel * ndl * 0.7, vec3(1.5));

    float up = reflect(-view, n).y;
    float env = mix(mix(0.15, 0.85, smoothstep(-rough - 0.05, rough + 0.05, up)), ambient + 0.15, rough);
    vec3 grazing = max(vec3(1.0 - rough), f0) - f0;
    vec3 reflection = env * (f0 + grazing * pow(1.0 - ndv, 5.0));

    float shadow = mix(1.0, ao, 0.5);
    vec3 body = base * (1.0 - metal) * (ambient * ao + 0.7 * ndl * shadow);
    return body + spec * shadow + reflection * ao;
}

void main() {
    if (u_mode == 8) { o_color = vec4(u_tint, 1.0); return; }

    vec3 view = normalize(u_eye - v_position);
    vec3 n = normalize(v_normal);
    if (!gl_FrontFacing) n = -n;

    float ao = 1.0, rough = 1.0, metal = 0.0, scatter = 0.0, emission = 0.0;
    if (u_has_packed_map) {
        vec4 orm = texture(u_packed_map, v_uv);
        if (u_channels.x >= 0) ao = orm[u_channels.x];
        if (u_channels.y >= 0) rough = orm[u_channels.y];
        if (u_channels.z >= 0) metal = orm[u_channels.z];
        if (u_scatter >= 0) scatter = orm[u_scatter];
        if (u_emission >= 0) emission = orm[u_emission];
    }

    vec3 base = u_tint;
    if (u_mode == 0 && u_has_color_map) {
        vec4 t = texture(u_color_map, v_uv);
        if (u_alpha_cutout && t.a < 0.33) discard;
        base = t.rgb;
    } else if (u_mode == 3) {
        float c = mod(floor(v_uv.x * 16.0) + floor(v_uv.y * 16.0), 2.0);
        base = mix(vec3(0.25), vec3(0.85), c) * mix(vec3(1.0, 0.7, 0.7), vec3(0.7, 0.8, 1.0), fract(v_uv.x));
    } else if (u_mode == 4) {
        base = v_color.rgb;
    }
    if (u_mode == 0 && u_has_normal_map) n = apply_normal_map(n);
    if (u_mode == 2) { o_color = vec4(n * 0.5 + 0.5, 1.0); return; }
    if (u_mode == 4) { o_color = vec4(base, 1.0); return; }
    if (u_mode >= 5) {
        int channel = u_channels[u_mode - 5];
        float value = u_mode == 5 ? ao : u_mode == 6 ? rough : metal;
        // Purple marks parts that have no value for this.
        o_color = u_has_packed_map && channel >= 0 ? vec4(vec3(value), 1.0) : vec4(0.28, 0.12, 0.34, 1.0);
        return;
    }

    // Headlight plus a sky/ground term, so every side stays readable.
    vec3 key = normalize(view + vec3(0.35, 0.5, 0.2));
    float diffuse = max(dot(n, key), 0.0);
    float ambient = mix(0.28, 0.46, n.y * 0.5 + 0.5);
    float spec = pow(max(dot(n, normalize(key + view)), 0.0), 40.0) * 0.08;
    if (u_mode == 0 && u_has_packed_map) {
        // A cheap stand-in for subsurface scattering: light wraps past the
        // shadow edge and picks up a red tint.
        float wrap = max((dot(n, key) + 0.5) / 1.5, 0.0) - diffuse;
        vec3 glow = base * vec3(0.7, 0.18, 0.1) * wrap * scatter * ao;
        o_color = vec4(shade_packed(base, n, view, key, ambient, ao, rough, metal) + glow + base * u_emission_tint * emission, 1.0);
        return;
    }
    o_color = vec4(base * (ambient + 0.7 * diffuse) + spec, 1.0);
}
"#;

impl Renderer {
    pub fn new(gl: &glow::Context) -> Result<Self, String> {
        // SAFETY: called with eframe's current GL context.
        let program = unsafe {
            let program = gl.create_program()?;
            for (kind, source) in [(glow::VERTEX_SHADER, VERTEX_SHADER), (glow::FRAGMENT_SHADER, FRAGMENT_SHADER)] {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, source);
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    return Err(gl.get_shader_info_log(shader));
                }
                gl.attach_shader(program, shader);
                gl.delete_shader(shader);
            }
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                return Err(gl.get_program_info_log(program));
            }
            program
        };
        Ok(Self { program, mesh: None, grid: None, skeleton: None, textures: HashMap::new() })
    }

    /// Replace the uploaded geometry with one LOD of each model. Their indices
    /// follow each other in the order given.
    pub fn set_mesh(&mut self, gl: &glow::Context, meshes: &[(&Model, usize)]) {
        let mut vertices: Vec<Vertex> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        let mut bones = Vec::new();
        for &(model, lod_index) in meshes {
            let lod = &model.lods[lod_index];
            let colors = lod.colors.first().map(|c| &c.1);
            let uvs = lod.uvs.first();
            let base = vertices.len() as u32;
            vertices.extend((0..lod.positions.len()).map(|i| Vertex {
                position: to_view(lod.positions[i]).to_array(),
                normal: to_view(lod.normals[i]).to_array(),
                uv: uvs.map_or([0.0; 2], |u| u[i]),
                color: colors.map_or([255; 4], |c| c[i]),
            }));
            indices.extend(lod.indices.iter().map(|&i| base + i));
            bones.extend(skeleton_lines(model));
        }

        let (mut min, mut max) = (Vec3::splat(f32::MAX), Vec3::splat(f32::MIN));
        for v in &vertices {
            min = min.min(v.position.into());
            max = max.max(v.position.into());
        }

        for old in [self.mesh.take(), self.grid.take(), self.skeleton.take()].into_iter().flatten() {
            delete_buffer(gl, old);
        }
        if vertices.is_empty() {
            return;
        }
        self.mesh = upload(gl, &vertices, Some(&indices));
        self.grid = upload(gl, &grid_lines(min, max), None);
        if !bones.is_empty() {
            self.skeleton = upload(gl, &bones, None);
        }
    }

    pub fn clear_textures(&mut self, gl: &glow::Context) {
        for texture in self.textures.drain().filter_map(|(_, t)| t) {
            // SAFETY: the texture was created on this context and is dropped from the map.
            unsafe { gl.delete_texture(texture) };
        }
    }

    fn texture(&mut self, gl: &glow::Context, path: &Path) -> Option<glow::Texture> {
        if let Some(t) = self.textures.get(path) {
            return *t;
        }
        let texture = match load_texture(gl, path) {
            Ok(t) => Some(t),
            Err(e) => {
                console::error(format!("Texture {}: {e}", path.display()));
                None
            }
        };
        self.textures.insert(path.to_owned(), texture);
        texture
    }

    /// Draw into the current viewport and scissor rectangle.
    pub fn paint(&mut self, gl: &glow::Context, camera: &Camera, aspect: f32, options: Options, sections: &[DrawSection]) {
        let maps: Vec<_> = sections
            .iter()
            .map(|s| {
                let color = s.color_map.as_deref().and_then(|p| self.texture(gl, p));
                let normal = s.normal_map.as_deref().filter(|_| options.normal_maps).and_then(|p| self.texture(gl, p));
                let packed = s.packed_map.as_deref().filter(|_| options.packed_maps).and_then(|p| self.texture(gl, p));
                (color, normal, packed)
            })
            .collect();
        let matrix = camera.view_projection(aspect);

        // SAFETY: all objects belong to this context, and index ranges were
        // validated by the parser.
        unsafe {
            let [r, g, b] = options.background;
            gl.clear_color(r, g, b, 1.0);
            gl.depth_mask(true);
            gl.clear_depth_f32(1.0);
            // The themed preview has already painted its background in egui.
            let color = if options.preserve_backdrop { 0 } else { glow::COLOR_BUFFER_BIT };
            gl.clear(color | glow::DEPTH_BUFFER_BIT);
            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LEQUAL);
            gl.disable(glow::BLEND);

            // With every part hidden there is only the background.
            let Some(mesh) = &self.mesh else {
                gl.enable(glow::BLEND);
                gl.disable(glow::DEPTH_TEST);
                return;
            };
            gl.use_program(Some(self.program));
            let at = |name| gl.get_uniform_location(self.program, name);
            gl.uniform_matrix_4_f32_slice(at("u_view_projection").as_ref(), false, &matrix.to_cols_array());
            let eye = camera.eye();
            gl.uniform_3_f32(at("u_eye").as_ref(), eye.x, eye.y, eye.z);
            gl.uniform_1_i32(at("u_color_map").as_ref(), 0);
            gl.uniform_1_i32(at("u_normal_map").as_ref(), 1);
            gl.uniform_1_i32(at("u_packed_map").as_ref(), 2);
            let has_packed = at("u_has_packed_map");
            let channels = at("u_channels");
            let scatter = at("u_scatter");
            let emission = at("u_emission");
            let emission_tint = at("u_emission_tint");
            let mode = at("u_mode");
            let tint = at("u_tint");
            let has_color = at("u_has_color_map");
            let has_normal = at("u_has_normal_map");
            let cutout = at("u_alpha_cutout");

            if options.grid {
                if let Some(grid) = &self.grid {
                    gl.uniform_1_i32(mode.as_ref(), FLAT);
                    gl.uniform_3_f32(tint.as_ref(), 0.25, 0.27, 0.31);
                    gl.bind_vertex_array(Some(grid.vao));
                    gl.draw_arrays(glow::LINES, 0, grid.count);
                }
            }

            if options.cull_backfaces {
                gl.enable(glow::CULL_FACE);
                gl.cull_face(glow::BACK);
                gl.front_face(glow::CCW);
            }
            gl.bind_vertex_array(Some(mesh.vao));
            gl.enable(glow::POLYGON_OFFSET_FILL);
            gl.polygon_offset(1.0, 1.0);
            for (s, (color, normal, packed)) in sections.iter().zip(&maps) {
                let index = |c: Option<u8>| c.map_or(-1, i32::from);
                gl.uniform_3_i32(channels.as_ref(), index(s.channels.occlusion), index(s.channels.roughness), index(s.channels.metallic));
                gl.uniform_1_i32(scatter.as_ref(), index(s.channels.scatter));
                gl.uniform_1_i32(emission.as_ref(), index(s.channels.emission));
                let [r, g, b] = s.channels.emission_tint.unwrap_or([0.0; 3]);
                gl.uniform_3_f32(emission_tint.as_ref(), r, g, b);
                gl.uniform_1_i32(has_packed.as_ref(), packed.is_some() as i32);
                gl.active_texture(glow::TEXTURE2);
                gl.bind_texture(glow::TEXTURE_2D, *packed);
                gl.uniform_1_i32(mode.as_ref(), options.shading as i32);
                gl.uniform_3_f32(tint.as_ref(), s.tint[0], s.tint[1], s.tint[2]);
                gl.uniform_1_i32(has_color.as_ref(), color.is_some() as i32);
                gl.uniform_1_i32(has_normal.as_ref(), normal.is_some() as i32);
                gl.uniform_1_i32(cutout.as_ref(), s.alpha_cutout as i32);
                gl.active_texture(glow::TEXTURE1);
                gl.bind_texture(glow::TEXTURE_2D, *normal);
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, *color);
                gl.draw_elements(glow::TRIANGLES, s.index_count as i32, glow::UNSIGNED_INT, (s.first_index * 4) as i32);
            }
            gl.disable(glow::POLYGON_OFFSET_FILL);

            if options.wireframe {
                gl.polygon_mode(glow::FRONT_AND_BACK, glow::LINE);
                gl.uniform_1_i32(mode.as_ref(), FLAT);
                gl.uniform_3_f32(tint.as_ref(), 0.05, 0.85, 0.75);
                for s in sections {
                    gl.draw_elements(glow::TRIANGLES, s.index_count as i32, glow::UNSIGNED_INT, (s.first_index * 4) as i32);
                }
                gl.polygon_mode(glow::FRONT_AND_BACK, glow::FILL);
            }
            gl.disable(glow::CULL_FACE);

            if options.skeleton {
                if let Some(bones) = &self.skeleton {
                    gl.disable(glow::DEPTH_TEST);
                    gl.uniform_1_i32(mode.as_ref(), FLAT);
                    gl.uniform_3_f32(tint.as_ref(), 1.0, 0.75, 0.2);
                    gl.bind_vertex_array(Some(bones.vao));
                    gl.draw_arrays(glow::LINES, 0, bones.count);
                }
            }

            gl.bind_vertex_array(None);
            gl.use_program(None);
            gl.disable(glow::DEPTH_TEST);
            gl.enable(glow::BLEND);
        }
    }

    pub fn destroy(&mut self, gl: &glow::Context) {
        self.clear_textures(gl);
        for buffer in [self.mesh.take(), self.grid.take(), self.skeleton.take()].into_iter().flatten() {
            delete_buffer(gl, buffer);
        }
        // SAFETY: the renderer is not used again after this.
        unsafe { gl.delete_program(self.program) };
    }
}

fn line_vertex(p: Vec3) -> Vertex {
    Vertex { position: p.to_array(), normal: [0.0, 1.0, 0.0], uv: [0.0; 2], color: [255; 4] }
}

/// A floor grid under the mesh.
fn grid_lines(min: Vec3, max: Vec3) -> Vec<Vertex> {
    let center = (min + max) * 0.5;
    let half = (max - min).max_element().max(0.01) * 0.75;
    let mut out = Vec::new();
    for i in -10..=10 {
        let d = half * i as f32 / 10.0;
        let (x, z) = (center.x, center.z);
        for p in [
            Vec3::new(x - half, min.y, z + d),
            Vec3::new(x + half, min.y, z + d),
            Vec3::new(x + d, min.y, z - half),
            Vec3::new(x + d, min.y, z + half),
        ] {
            out.push(line_vertex(p));
        }
    }
    out
}

/// One line from each bone to its parent, in the reference pose.
/// Where each bone is, in the viewer's coordinates.
pub fn bone_points(model: &Model) -> Vec<Vec3> {
    bone_world(model).into_iter().map(|(p, ..)| to_view(p.to_array())).collect()
}

fn skeleton_lines(model: &Model) -> Vec<Vertex> {
    let world = bone_world(model);
    let mut out = Vec::new();
    for (bone, current) in model.bones.iter().zip(&world) {
        let parent = usize::try_from(bone.parent).ok().and_then(|p| world.get(p));
        if let Some((pp, ..)) = parent {
            out.push(line_vertex(to_view(pp.to_array())));
            out.push(line_vertex(to_view(current.0.to_array())));
        }
    }
    out
}

fn bone_world(model: &Model) -> Vec<(Vec3, Quat, Vec3)> {
    // Position, rotation and scale of each bone in model space.
    let mut world: Vec<(Vec3, Quat, Vec3)> = Vec::with_capacity(model.bones.len());
    for bone in &model.bones {
        let position = Vec3::from(bone.position);
        let [x, y, z, w] = bone.rotation;
        let rotation = Quat::from_xyzw(x, y, z, w).normalize();
        // Parents are always stored before their children.
        let parent = usize::try_from(bone.parent).ok().and_then(|p| world.get(p).copied());
        let current = match parent {
            Some((pp, pr, ps)) => (pp + pr * (ps * position), pr * rotation, ps * Vec3::from(bone.scale)),
            None => (position, rotation, Vec3::from(bone.scale)),
        };
        world.push(current);
    }
    world
}

fn upload(gl: &glow::Context, vertices: &[Vertex], indices: Option<&[u32]>) -> Option<Buffer> {
    // SAFETY: the attribute layout below matches `Vertex` (repr(C)).
    let result = unsafe {
        (|| -> Result<Buffer, String> {
            let vao = gl.create_vertex_array()?;
            let vbo = gl.create_buffer()?;
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vbo));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytemuck::cast_slice(vertices), glow::STATIC_DRAW);
            let stride = std::mem::size_of::<Vertex>() as i32;
            for (location, size, offset) in [(0, 3, 0), (1, 3, 12), (2, 2, 24)] {
                gl.enable_vertex_attrib_array(location);
                gl.vertex_attrib_pointer_f32(location, size, glow::FLOAT, false, stride, offset);
            }
            gl.enable_vertex_attrib_array(3);
            gl.vertex_attrib_pointer_f32(3, 4, glow::UNSIGNED_BYTE, true, stride, 32);
            let mut ebo = None;
            let mut count = vertices.len();
            if let Some(indices) = indices {
                let buffer = gl.create_buffer()?;
                gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(buffer));
                gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, bytemuck::cast_slice(indices), glow::STATIC_DRAW);
                ebo = Some(buffer);
                count = indices.len();
            }
            gl.bind_vertex_array(None);
            Ok(Buffer { vao, vbo, ebo, count: count as i32 })
        })()
    };
    result.map_err(|e| console::error(format!("GPU upload failed: {e}"))).ok()
}

fn delete_buffer(gl: &glow::Context, buffer: Buffer) {
    // SAFETY: the buffer is owned and consumed here.
    unsafe {
        gl.delete_vertex_array(buffer.vao);
        gl.delete_buffer(buffer.vbo);
        if let Some(ebo) = buffer.ebo {
            gl.delete_buffer(ebo);
        }
    }
}

fn load_texture(gl: &glow::Context, path: &Path) -> Result<glow::Texture, String> {
    let mut rgba = if let Some(pixels) = crate::cache::image(path) {
        pixels
    } else {
        let (w, h, pixels) = crate::cache::decode(&crate::cache::TEXTURES, || crate::cache::stamp(path), || {
            let rgba = image::open(path)?.into_rgba8();
            Ok((rgba.width(), rgba.height(), rgba.into_raw()))
        }).map_err(|e| e.to_string())?;
        std::sync::Arc::new(image::RgbaImage::from_raw(w, h, pixels).ok_or("Invalid texture dimensions")?)
    };
    // SAFETY: a plain query on the current context.
    let limit = unsafe { gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE) }.clamp(1024, 8192) as u32;
    if rgba.width() > limit || rgba.height() > limit {
        let image = image::DynamicImage::ImageRgba8(std::sync::Arc::unwrap_or_clone(rgba));
        rgba = std::sync::Arc::new(image.resize(limit, limit, image::imageops::FilterType::Triangle).into_rgba8());
    }
    // SAFETY: `rgba` holds exactly width * height * 4 bytes.
    unsafe {
        let texture = gl.create_texture()?;
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            rgba.width() as i32,
            rgba.height() as i32,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(Some(rgba.as_raw())),
        );
        gl.generate_mipmap(glow::TEXTURE_2D);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::REPEAT as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::REPEAT as i32);
        Ok(texture)
    }
}
