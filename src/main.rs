mod app;
mod astro;
mod camera;
mod mapview;
mod math;
mod osm;
mod renderer;
mod roadgraph;
mod signals;
mod world;

use std::io;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossterm::event::{self, Event, MouseButton, MouseEventKind};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use crossterm::{execute, ExecutableCommand};
use log::debug;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Rect};
use ratatui::widgets::Paragraph;
use ratatui::Terminal;

use app::App;

const FRAME_TIME: Duration = Duration::from_millis(33); // ~30fps
const SNAPSHOT_INTERVAL: Duration = Duration::from_millis(500);

fn main() -> io::Result<()> {
    env_logger::init();
    debug!("terminal-ascii-city starting");

    // Optional city selection: a preset name (manhattan/tokyo/london/paris/
    // demo), "procedural", "lat,lon", or an explicit "s,w,n,e" bbox. No
    // argument keeps the original default (Midtown South Manhattan). User
    // request, 2026-09-17: "can I select another map to go to?"
    let city_arg = std::env::args().nth(1);
    let city = osm::resolve_city(city_arg.as_deref());

    enable_raw_mode()?;
    io::stdout().execute(EnterAlternateScreen)?;
    // Mouse capture for click-to-travel in the map view (user request,
    // 2026-09-17: "click here with a mouse, and I am dropped in the place").
    execute!(io::stdout(), crossterm::event::EnableMouseCapture)?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;

    let result = run(&mut terminal, city);

    execute!(io::stdout(), crossterm::event::DisableMouseCapture)?;
    disable_raw_mode()?;
    io::stdout().execute(LeaveAlternateScreen)?;
    debug!("terminal-ascii-city exiting");
    result
}

fn run(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>, city: osm::CitySelection) -> io::Result<()> {
    // App::new() blocks on the Overpass fetch — measured anywhere from ~5s
    // (healthy mirror) to ~50s (falling through dead ones) before it returns.
    // Without this, the terminal sits on a blank alternate screen that whole
    // time with zero feedback, easy to mistake for a hang or a compile step
    // (confirmed: a user asked exactly that, 2026-09-17). Draw something
    // before making the blocking call, not after — skipped entirely for an
    // explicit procedural choice, which needs no network call at all.
    if let osm::CitySelection::Bbox(_, label) = &city {
        terminal.draw(|f| {
            let area = f.area();
            let msg = Paragraph::new(format!(
                "Loading {label} from OpenStreetMap...\n\n\
                 (falls back to a procedural city if Overpass is unreachable — \
                 can take up to ~50s)"
            ))
            .alignment(Alignment::Center);
            f.render_widget(msg, area);
        })?;
    }

    let mut app = App::new(1, city);
    let mut last_snapshot = Instant::now();

    let mut last_render_ms = 0.0;

    while app.running {
        let frame_start = Instant::now();

        while event::poll(Duration::ZERO)? {
            match event::read()? {
                Event::Key(key) => app.on_key(key),
                Event::Mouse(m) if app.show_map && matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) => {
                    let size = terminal.size()?;
                    let area = Rect { x: 0, y: 0, width: size.width, height: size.height };
                    let (wx, wz) = mapview::screen_to_world(&app.camera, &app.world, app.map_zoom_m, area, m.column, m.row);
                    app.travel_to(wx, wz);
                }
                _ => {}
            }
        }

        let render_start = Instant::now();
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        terminal.draw(|f| {
            let area = f.area();
            let status = if app.show_map {
                let buf = f.buffer_mut();
                mapview::render_map_view(buf, area, &app.camera, &app.world, now_secs, app.map_zoom_m);
                let zoom_desc = match app.map_zoom_m {
                    Some(r) => format!("{r:.0}m radius"),
                    None => "whole city".to_string(),
                };
                format!(
                    " MAP VIEW ({zoom_desc}) — [/] zoom, WASD move, J/L turn, M walk view, Q quit "
                )
            } else {
                renderer::render_scene(f, area, &app.camera, &app.world, now_secs, app.show_labels);
                format!(
                    " pos=({:.1},{:.1},{:.1}) yaw={:.2} pitch={:.2} render={:.1}ms buildings={} — WASD move, J/L turn, I/K look, N labels, M map, Q quit ",
                    app.camera.pos.x, app.camera.pos.y, app.camera.pos.z, app.camera.yaw, app.camera.pitch,
                    last_render_ms, app.world.buildings.len()
                )
            };
            if area.height > 0 {
                let bar_area = ratatui::layout::Rect {
                    x: area.x,
                    y: area.y + area.height.saturating_sub(1),
                    width: area.width,
                    height: 1.min(area.height),
                };
                f.render_widget(Paragraph::new(status), bar_area);
            }
        })?;
        last_render_ms = render_start.elapsed().as_secs_f64() * 1000.0;

        if last_snapshot.elapsed() >= SNAPSHOT_INTERVAL {
            debug!(
                "snapshot: pos=({:.1},{:.1},{:.1}) yaw={:.2} pitch={:.2} render={:.1}ms",
                app.camera.pos.x, app.camera.pos.y, app.camera.pos.z, app.camera.yaw, app.camera.pitch,
                last_render_ms
            );
            last_snapshot = Instant::now();
        }

        let elapsed = frame_start.elapsed();
        if elapsed < FRAME_TIME {
            std::thread::sleep(FRAME_TIME - elapsed);
        }
    }

    Ok(())
}
