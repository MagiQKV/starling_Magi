//! Reproducible production `Renderer::render` cloud benchmark (steady, moving, inside, fast, shader pack).
use glam::DVec3;
use std::io::{Cursor, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;
use sunrise_client_render::clouds::{self, CLOUD_HEIGHT};
use sunrise_client_render::fog::FogData;
use sunrise_client_render::gfx::{Frame, Renderer, RendererDevice, panorama};
use sunrise_client_render::graphics::{Graphics, GraphicsApi};
use sunrise_client_render::hud::HudBatch;
use sunrise_client_render::resource_source::ResourceSource;
use sunrise_client_render::spans;
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::window::{Window, WindowId};

const WARMUP: usize = 16;
const FRAMES: usize = 200;
const WIDTH: u32 = 320;
const HEIGHT: u32 = 180;

fn load_cloud_texture() -> (String, (u32, u32, Vec<bool>)) {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--assets"
            && let Some(dir) = args.next()
        {
            let root = Path::new(&dir);
            if root.join(clouds::TEXTURE).is_file() {
                let source = ResourceSource::directory(root.to_path_buf());
                if let Ok(tex) = clouds::load(&source) {
                    return (
                        format!("vanilla 26.3 clouds.png ({}x{})", tex.0, tex.1),
                        tex,
                    );
                }
            }
        }
    }
    let (w, h) = (256u32, 256u32);
    let cells = (0..w * h)
        .map(|i| {
            let (x, z) = (i % w, i / w);
            ((x / 4 + z / 3) % 3 == 0) && ((x ^ z) & 7 != 0)
        })
        .collect();
    ("synthetic 256x256".to_owned(), (w, h, cells))
}

fn summarize(samples_us: &[f64]) -> (f64, f64, f64, f64, f64) {
    let mut sorted = samples_us.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let avg = sorted.iter().sum::<f64>() / sorted.len().max(1) as f64;
    let pct = |p: f64| sorted[((sorted.len() - 1) as f64 * p).round() as usize];
    (
        avg,
        pct(0.50),
        pct(0.95),
        pct(0.99),
        *sorted.last().unwrap_or(&0.0),
    )
}

fn build_pack_clouds() -> sunrise_shaders::Pack {
    let vsh = "#version 130\n\
               varying vec4 v_col;\n\
               void main() {\n\
                   int corner = gl_VertexID % 4;\n\
                   vec4 p = gl_Vertex;\n\
                   if (corner == 1) p.x += 0.05;\n\
                   gl_Position = gl_ModelViewProjectionMatrix * p;\n\
                   v_col = gl_Color;\n\
               }\n";
    let fsh = "#version 130\n\
               varying vec4 v_col;\n\
               /* DRAWBUFFERS:0 */\n\
               void main() { gl_FragData[0] = v_col; }\n";
    let final_vsh = "#version 120\nvarying vec2 uv;\nvoid main(){ uv = gl_MultiTexCoord0.xy; gl_Position = ftransform(); }\n";
    let final_fsh = "#version 120\nuniform sampler2D colortex0;\nvarying vec2 uv;\nvoid main(){ gl_FragColor = texture2D(colortex0, uv); }\n";
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, src) in [
        ("shaders/gbuffers_clouds.vsh", vsh),
        ("shaders/gbuffers_clouds.fsh", fsh),
        ("shaders/final.vsh", final_vsh),
        ("shaders/final.fsh", final_fsh),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(src.as_bytes()).unwrap();
    }
    sunrise_shaders::Pack::from_zip_bytes("bench-clouds-pack", zip.finish().unwrap().into_inner())
        .unwrap()
}

fn make_frame<'a>(
    hud: &'a HudBatch,
    texture: &'a (u32, u32, Vec<bool>),
    camera: DVec3,
    range: i32,
    fast: bool,
    step: i64,
) -> Frame<'a> {
    Frame {
        eye: DVec3::ZERO,
        eye_rotation: [0.0; 2],
        first_person: true,
        shadow_scene_revision: (0, 0),
        shadow_cache: false,
        weather: &[],
        weather_time: sunrise_client_render::weather::Time::new(0, 0.0),
        camera,
        yaw: 25.0,
        pitch: -20.0,
        roll: 0.0,
        fov_degrees: 70.0,
        cull_fov_degrees: 70.0,
        bob: glam::Mat4::IDENTITY,
        view_transform: glam::Mat4::IDENTITY,
        spin: glam::Mat4::IDENTITY,
        sky: sunrise_client_render::environment::Sky::default(),
        distance: 12.0,
        detail_distance: 12.0,
        shadow_distance: None,
        depth_far: 4096.0,
        underwater: false,
        water_plane: None,
        cave_culling: false,
        title: false,
        sky_pass: false,
        sky_blocked: false,
        skybox: false,
        end_sky: false,
        end_sky_sprite: None,
        boss_world_fog: false,
        environment_fog: None,
        water_fog: [0.0; 3],
        fog: Some(FogData {
            color: [0.5, 0.7, 1.0, 1.0],
            environmental_start: 0.0,
            environmental_end: 2048.0,
            render_distance_start: 1024.0,
            render_distance_end: 2048.0,
            sky_end: 2048.0,
            cloud_end: range as f32 * 16.0,
        }),
        dark_disc: false,
        outline: Vec::new(),
        outline_after_terrain: false,
        outline_high_contrast: false,
        debug_lines: &[],
        debug_lines_on_top: &[],
        debug_crosshair: &[],
        hud,
        glint_alpha: 0.75,
        glint_ticks: 0.0,
        nether_lighting: false,
        entities: &[],
        explicit_particles: None,
        static_block_entities: &[],
        visible_static_block_entity_sections: &[],
        static_block_entity_stats: Default::default(),
        entity_motion: &[],
        entity_motion_posed: &[],
        glowing: &[],
        entity_spans: &[],
        skin: None,
        dynamic_lights: &[],
        colored_lights: &[],
        emissive_layers: &[],
        clouds: Some(clouds::Input {
            texture,
            uv: [0.5, 0.5],
            camera,
            time: step,
            partial_tick: 0.25,
            range,
            fast,
            color: [1.0, 1.0, 1.0, 0.8],
            height: CLOUD_HEIGHT,
        }),
        lightning: Default::default(),
        additive: &[],
        see_through: &[],
        world_primitives: Default::default(),
        shadow_only: &[],
        celestial: &[],
        celestial_bodies: &[],
        stars: None,
        hand: &[],
        hand_items: &[],
        hand_fov_degrees: 70.0,
        screen: &[],
        pack: Default::default(),
        border: None,
        game_time: 0.0,
        shader_game_time: 0.0,
        crumbling_sprite: [0.0; 4],
        end_portal_sprites: [[0.0; 4]; 2],
        ticks: step.max(0) as u64,
        darkness: (0.0, 0.0),
        night_vision: 0.0,
        block_flicker: 0.0,
        boss_darken: 0.0,
        menu_blur: None,
        menu_blur_cache: false,
        chunk_fade: 0.0,
        post_effects: sunrise_client_render::post_chain::Request::none(),
    }
}

fn run_bench(window: Arc<Window>) {
    let (tex_label, texture) = load_cloud_texture();
    let mode = if std::env::var_os("SUNRISE_NO_GPU_CLOUDS").is_some() {
        "cpu_fallback"
    } else if std::env::var_os("SUNRISE_GPU_CLOUDS").is_some_and(|v| v != "0") {
        "gpu_clouds_forced"
    } else {
        "gpu_clouds_auto"
    };
    let white = [255u8; 16 * 16 * 4];
    let zero = [0u8; 4];
    let mut renderer = pollster::block_on(Renderer::new(
        window,
        true,
        &white,
        16,
        16,
        1,
        &[],
        &[],
        (&white, 16, 16),
        None,
        (&zero, 1, 1),
        (&zero, 1, 1),
        (&zero, 1),
        Arc::new(panorama::Faces::colour([0, 0, 0, 255])),
        None,
        RendererDevice::New,
        GraphicsApi::Vulkan,
        true,
        (true, false),
        &Graphics::default(),
        Default::default(),
        Default::default(),
    ))
    .expect("offscreen renderer");
    renderer.resize(WIDTH, HEIGHT);
    let hud = HudBatch::scratch([WIDTH, HEIGHT]);
    spans::record_here(true);
    println!("mode={mode} texture={tex_label:?} size={WIDTH}x{HEIGHT} frames={FRAMES}");

    let scenarios: &[(&str, f64, f64, i32, bool, bool)] = &[
        ("steady_below_r128", 120.0, 0.0, 128, false, false),
        ("moving_below_r128", 120.0, 1.2, 128, false, false),
        (
            "moving_inside_r128",
            f64::from(CLOUD_HEIGHT) + 2.0,
            1.2,
            128,
            false,
            false,
        ),
        ("moving_fast_r128", 120.0, 1.2, 128, true, false),
        ("steady_below_r32", 120.0, 0.0, 32, false, false),
        ("moving_below_r32", 120.0, 1.2, 32, false, false),
        ("pack_moving_below_r128", 120.0, 1.2, 128, false, true),
    ];

    for &(name, cam_y, speed, range, fast, with_pack) in scenarios {
        if with_pack {
            let pack = build_pack_clouds();
            let mut macros = sunrise_shaders::Macros::standard();
            renderer.define_pack_macros(&mut macros);
            let (props, _) = sunrise_shaders::read_properties(&pack, &mut macros);
            let post =
                sunrise_shaders::load_post(&pack, "", &props, &macros, &renderer.pack_inputs());
            renderer
                .set_shader_pack(0, Some(post), &[])
                .expect("pack installs");
        } else {
            renderer.drop_shader_packs();
        }
        let mut cloud_us = Vec::with_capacity(FRAMES);
        let mut frame_us = Vec::with_capacity(FRAMES);
        for i in 0..(WARMUP + FRAMES) {
            let x = i as f64 * speed;
            let frame = make_frame(
                &hud,
                &texture,
                DVec3::new(x, cam_y, 12.0),
                range,
                fast,
                i as i64,
            );
            let _ = spans::take_raw();
            let t0 = Instant::now();
            renderer.render(&frame, None).expect("render");
            let total_us = t0.elapsed().as_secs_f64() * 1e6;
            let recorded = spans::take_raw();
            let clouds_ms: f64 = recorded
                .iter()
                .filter(|s| s.name == "clouds")
                .map(|s| f64::from(s.ms))
                .sum();
            if i >= WARMUP {
                cloud_us.push(clouds_ms * 1000.0);
                frame_us.push(total_us);
            }
        }
        let (c_avg, c_p50, c_p95, c_p99, c_max) = summarize(&cloud_us);
        let (f_avg, f_p50, f_p95, f_p99, f_max) = summarize(&frame_us);
        let mut top5 = cloud_us.clone();
        top5.sort_by(|a, b| b.total_cmp(a));
        top5.truncate(5);
        println!(
            "{name:24} clouds_us(avg={c_avg:7.1} p50={c_p50:6.1} p95={c_p95:7.1} p99={c_p99:7.1} max={c_max:7.1}) \
             frame_us(avg={f_avg:8.1} p50={f_p50:8.1} p95={f_p95:8.1} p99={f_p99:8.1} max={f_max:8.1}) top5_clouds_us={top5:.1?}"
        );
    }
}

fn main() {
    struct App;
    impl ApplicationHandler for App {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            let window = Arc::new(
                event_loop
                    .create_window(Window::default_attributes().with_visible(false))
                    .unwrap(),
            );
            run_bench(window);
            event_loop.exit();
        }
        fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
    }
    let mut builder = EventLoop::builder();
    #[cfg(target_os = "linux")]
    {
        use winit::platform::x11::EventLoopBuilderExtX11;
        builder.with_any_thread(true);
    }
    #[cfg(target_os = "windows")]
    {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        builder.with_any_thread(true);
    }
    builder.build().unwrap().run_app(&mut App).unwrap();
}
