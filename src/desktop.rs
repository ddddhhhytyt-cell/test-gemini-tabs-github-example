#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use device_query::{DeviceQuery, DeviceState};
use eframe::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use fs2::FileExt;
use memmap2::MmapMut;
use rand::RngExt;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SQUARE_SIZE: f32 = 92.0;
const SQUARE_SPACING: f32 = 14.0;
const SHM_SIZE: usize = 65536;
const STALE_TIMEOUT_MS: u64 = 1500;

/// Квадрат с 5 рандомными символами и цветом
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Square {
    id: u64,
    text: String,
    color: [u8; 3],
}

impl Square {
    fn new_random() -> Self {
        let mut rng = rand::rng();
        const CHARSET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
        let text: String = (0..5)
            .map(|_| {
                let idx = rng.random_range(0..CHARSET.len());
                CHARSET[idx] as char
            })
            .collect();

        const PALETTE: &[[u8; 3]] = &[
            [59, 130, 246], // Синий
            [16, 185, 129], // Изумрудный
            [245, 158, 11], // Янтарный
            [239, 68, 68],  // Красный
            [139, 92, 246], // Фиолетовый
            [236, 72, 153], // Розовый
            [14, 165, 233], // Голубой
            [249, 115, 22], // Оранжевый
        ];
        let color = PALETTE[rng.random_range(0..PALETTE.len())];

        Self {
            id: rng.random(),
            text,
            color,
        }
    }

    fn fill_color(&self) -> Color32 {
        Color32::from_rgb(self.color[0], self.color[1], self.color[2])
    }
}

/// Экранные координаты открытого окна (в физических пикселях экрана)
#[derive(Clone, Debug, Serialize, Deserialize)]
struct WindowInfo {
    window_id: u64,
    /// [min_x, min_y, max_x, max_y] клиентской области окна на экране
    rect_px: [i32; 4],
    updated_at_ms: u64,
}

impl WindowInfo {
    fn contains(&self, px: [i32; 2]) -> bool {
        px[0] >= self.rect_px[0]
            && px[0] <= self.rect_px[2]
            && px[1] >= self.rect_px[1]
            && px[1] <= self.rect_px[3]
    }
}

/// Активное перетаскивание квадрата (видимо всем открытым процессам)
#[derive(Clone, Debug, Serialize, Deserialize)]
struct ActiveDrag {
    drag_id: u64,
    source_window_id: u64,
    source_index: usize,
    square: Square,
    cursor_px: [i32; 2],
    updated_at_ms: u64,
}

/// Передача квадрата из одного окна в другое при отпускании кнопки мыши
#[derive(Clone, Debug, Serialize, Deserialize)]
struct PendingTransfer {
    transfer_id: u64,
    source_window_id: u64,
    target_window_id: u64,
    square: Square,
    drop_cursor_px: [i32; 2],
    created_at_ms: u64,
}

/// Общее состояние, разделяемое между всеми запущенными экземплярами .exe
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct SharedState {
    windows: Vec<WindowInfo>,
    active_drag: Option<ActiveDrag>,
    pending_transfers: Vec<PendingTransfer>,
}

/// Межпроцессный канал через общую память (Memory-Mapped File) + системную блокировку файла
struct IpcBus {
    file: File,
    mmap: MmapMut,
}

impl IpcBus {
    fn new() -> Option<Self> {
        let path = std::env::temp_dir().join("eframe_squares_ipc_v1.mmap");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .open(&path)
            .ok()?;

        file.lock_exclusive().ok()?;
        if file.metadata().map(|m| m.len()).unwrap_or(0) < SHM_SIZE as u64 {
            let _ = file.set_len(SHM_SIZE as u64);
        }
        // SAFETY: доступ к mmap синхронизирован через эксклюзивную блокировку файла (lock_exclusive)
        let mmap = unsafe { MmapMut::map_mut(&file).ok()? };
        let _ = file.unlock();

        Some(Self { file, mmap })
    }

    fn with_state<R>(&mut self, f: impl FnOnce(&mut SharedState) -> R) -> Option<R> {
        self.file.lock_exclusive().ok()?;
        let len =
            u32::from_le_bytes([self.mmap[0], self.mmap[1], self.mmap[2], self.mmap[3]]) as usize;

        let mut state: SharedState = if len > 0 && len + 4 <= SHM_SIZE {
            serde_json::from_slice(&self.mmap[4..4 + len]).unwrap_or_default()
        } else {
            SharedState::default()
        };

        let result = f(&mut state);

        if let Ok(bytes) = serde_json::to_vec(&state) {
            if bytes.len() + 4 <= SHM_SIZE {
                let new_len = (bytes.len() as u32).to_le_bytes();
                self.mmap[0..4].copy_from_slice(&new_len);
                self.mmap[4..4 + bytes.len()].copy_from_slice(&bytes);
            }
        }

        let _ = self.file.unlock();
        Some(result)
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

struct SquaresApp {
    window_id: u64,
    squares: Vec<Square>,
    ipc: Option<IpcBus>,
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    device_state: DeviceState,
    use_global_mouse: bool,
    calibrated_origin_px: [i32; 2],
    last_container_rect: Option<Rect>,
}

impl SquaresApp {
    fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let mut rng = rand::rng();
        let window_id: u64 = rng.random();
        let squares = (0..8).map(|_| Square::new_random()).collect();

        Self {
            window_id,
            squares,
            ipc: IpcBus::new(),
            #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
            device_state: DeviceState::new(),
            use_global_mouse: false,
            calibrated_origin_px: [0, 0],
            last_container_rect: None,
        }
    }

    /// Вычисляет прямоугольник слота index внутри контейнера container_rect
    fn slot_rect(index: usize, container_rect: Rect) -> Rect {
        let cols = ((container_rect.width() + SQUARE_SPACING) / (SQUARE_SIZE + SQUARE_SPACING))
            .floor()
            .max(1.0) as usize;
        let col = index % cols;
        let row = index / cols;
        let x = container_rect.min.x + col as f32 * (SQUARE_SIZE + SQUARE_SPACING);
        let y = container_rect.min.y + row as f32 * (SQUARE_SIZE + SQUARE_SPACING);
        Rect::from_min_size(Pos2::new(x, y), Vec2::splat(SQUARE_SIZE))
    }

    /// Определяет индекс целевого слота (0..num_slots) по локальным координатам курсора
    fn target_slot_index(local_pos: Pos2, container_rect: Rect, num_slots: usize) -> usize {
        if num_slots <= 1 {
            return 0;
        }

        for i in 0..num_slots {
            let r = Self::slot_rect(i, container_rect).expand(SQUARE_SPACING * 0.5);
            if r.contains(local_pos) {
                return i;
            }
        }
        let last_rect = Self::slot_rect(num_slots - 1, container_rect);
        if local_pos.y > last_rect.max.y
            && (local_pos.y >= last_rect.min.y && local_pos.x >= last_rect.min.x)
        {
            return num_slots - 1;
        }

        (0..num_slots)
            .min_by(|&a, &b| {
                let da = Self::slot_rect(a, container_rect)
                    .center()
                    .distance_sq(local_pos);
                let db = Self::slot_rect(b, container_rect)
                    .center()
                    .distance_sq(local_pos);
                da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
            })
            .unwrap_or(num_slots - 1)
    }

    /// Рисует один квадрат с 5 символами внутри
    fn draw_square(
        painter: &egui::Painter,
        rect: Rect,
        square: &Square,
        alpha: f32,
        elevated: bool,
    ) {
        let rounding = CornerRadius::same(10);

        if elevated {
            let shadow_rect = rect.translate(Vec2::new(4.0, 6.0));
            painter.rect_filled(
                shadow_rect,
                rounding,
                Color32::from_rgba_unmultiplied(0, 0, 0, 90),
            );
        }

        let base = square.fill_color();
        let fill =
            Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), (255.0 * alpha) as u8);
        let stroke_color = Color32::from_rgba_unmultiplied(
            255,
            255,
            255,
            (if elevated { 220.0 } else { 90.0 } * alpha) as u8,
        );

        painter.rect(
            rect,
            rounding,
            fill,
            Stroke::new(if elevated { 2.5_f32 } else { 1.5_f32 }, stroke_color),
            egui::StrokeKind::Inside,
        );

        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            &square.text,
            FontId::monospace(19.0),
            Color32::from_rgba_unmultiplied(255, 255, 255, (255.0 * alpha) as u8),
        );
    }
}

impl eframe::App for SquaresApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let now = now_ms();
        let ppp = ui.ctx().pixels_per_point();

        // 1. Читаем глобальное положение курсора и состояние кнопок мыши
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        let mouse = self.device_state.get_mouse();
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        let cursor_px = [mouse.coords.0, mouse.coords.1];
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        let global_mouse_down = mouse.button_pressed.iter().any(|&pressed| pressed);
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        if global_mouse_down {
            self.use_global_mouse = true;
        }
        let egui_primary_down = ui.ctx().input(|i| i.pointer.primary_down());
        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        let is_mouse_down = if self.use_global_mouse {
            global_mouse_down
        } else {
            egui_primary_down
        };
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        let is_mouse_down = egui_primary_down;

        // 2. Определяем экранные границы клиентской области текущего окна (в физических пикселях)
        if let Some(local_pos) = ui.ctx().input(|i| i.pointer.latest_pos()) {
            #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
            self.calibrated_origin_px = [
                cursor_px[0] - (local_pos.x * ppp).round() as i32,
                cursor_px[1] - (local_pos.y * ppp).round() as i32,
            ];
        }

        let screen_rect_pt = ui
            .ctx()
            .input(|i| i.viewport().inner_rect.unwrap_or(Rect::ZERO));
        let window_rect_px = if let Some(inner) = ui.ctx().input(|i| i.viewport().inner_rect) {
            [
                (inner.min.x * ppp).round() as i32,
                (inner.min.y * ppp).round() as i32,
                (inner.max.x * ppp).round() as i32,
                (inner.max.y * ppp).round() as i32,
            ]
        } else {
            [
                self.calibrated_origin_px[0],
                self.calibrated_origin_px[1],
                self.calibrated_origin_px[0] + (screen_rect_pt.width() * ppp).round() as i32,
                self.calibrated_origin_px[1] + (screen_rect_pt.height() * ppp).round() as i32,
            ]
        };

        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
        let local_cursor_pos = Pos2::new(
            (cursor_px[0] - window_rect_px[0]) as f32 / ppp,
            (cursor_px[1] - window_rect_px[1]) as f32 / ppp,
        );
        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
        let local_cursor_pos = ui
            .ctx()
            .input(|i| i.pointer.latest_pos())
            .unwrap_or(Pos2::ZERO);

        // 3. Синхронизация с общим состоянием (IPC между окнами)
        let my_id = self.window_id;
        let container_rect_for_drop = self
            .last_container_rect
            .unwrap_or_else(|| screen_rect_pt.shrink(20.0));

        let mut incoming_transfers: Vec<PendingTransfer> = Vec::new();
        let mut reclaimed_squares: Vec<Square> = Vec::new();
        let mut same_window_drop: Option<(usize, [i32; 2])> = None;

        let active_drag_snapshot: Option<ActiveDrag> = if let Some(ipc) = &mut self.ipc {
            ipc.with_state(|state| {
                state
                    .windows
                    .retain(|w| now.saturating_sub(w.updated_at_ms) < STALE_TIMEOUT_MS);

                if let Some(w) = state.windows.iter_mut().find(|w| w.window_id == my_id) {
                    w.rect_px = window_rect_px;
                    w.updated_at_ms = now;
                } else {
                    state.windows.push(WindowInfo {
                        window_id: my_id,
                        rect_px: window_rect_px,
                        updated_at_ms: now,
                    });
                }

                // Забираем квадраты, перетащенные в наше окно из другого окна
                let mut i = 0;
                while i < state.pending_transfers.len() {
                    if state.pending_transfers[i].target_window_id == my_id {
                        incoming_transfers.push(state.pending_transfers.remove(i));
                    } else if state.pending_transfers[i].source_window_id == my_id
                        && now.saturating_sub(state.pending_transfers[i].created_at_ms)
                            > STALE_TIMEOUT_MS
                    {
                        reclaimed_squares.push(state.pending_transfers.remove(i).square);
                    } else {
                        i += 1;
                    }
                }

                // Если мы являемся источником активного перетаскивания — обновляем или завершаем его
                if let Some(drag) = state.active_drag.clone() {
                    if drag.source_window_id == my_id {
                        if is_mouse_down {
                            if let Some(d) = &mut state.active_drag {
                                d.cursor_px = cursor_px;
                                d.updated_at_ms = now;
                            }
                        } else {
                            state.active_drag = None;

                            let inside_source = state
                                .windows
                                .iter()
                                .find(|w| w.window_id == my_id)
                                .map(|w| w.contains(cursor_px))
                                .unwrap_or(false);

                            if inside_source {
                                same_window_drop = Some((drag.source_index, cursor_px));
                            } else if let Some(target_win) = state
                                .windows
                                .iter()
                                .find(|w| w.window_id != my_id && w.contains(cursor_px))
                            {
                                state.pending_transfers.push(PendingTransfer {
                                    transfer_id: rand::rng().random(),
                                    source_window_id: my_id,
                                    target_window_id: target_win.window_id,
                                    square: drag.square,
                                    drop_cursor_px: cursor_px,
                                    created_at_ms: now,
                                });
                                same_window_drop = Some((drag.source_index, [i32::MIN, i32::MIN]));
                            }
                        }
                    } else if now.saturating_sub(drag.updated_at_ms) > STALE_TIMEOUT_MS {
                        state.active_drag = None;
                    }
                }

                state.active_drag.clone()
            })
            .flatten()
        } else {
            None
        };
        // 4. Применяем изменения в списке квадратов после броска (Drop)
        if let Some((src_idx, drop_px)) = same_window_drop {
            if src_idx < self.squares.len() {
                if drop_px == [i32::MIN, i32::MIN] {
                    self.squares.remove(src_idx);
                } else {
                    let drop_local = Pos2::new(
                        (drop_px[0] - window_rect_px[0]) as f32 / ppp,
                        (drop_px[1] - window_rect_px[1]) as f32 / ppp,
                    );
                    let target_idx = Self::target_slot_index(
                        drop_local,
                        container_rect_for_drop,
                        self.squares.len(),
                    );
                    let item = self.squares.remove(src_idx);
                    let insert_idx = target_idx.min(self.squares.len());
                    self.squares.insert(insert_idx, item);
                }
            }
        }

        for transfer in incoming_transfers {
            let drop_local = Pos2::new(
                (transfer.drop_cursor_px[0] - window_rect_px[0]) as f32 / ppp,
                (transfer.drop_cursor_px[1] - window_rect_px[1]) as f32 / ppp,
            );
            let target_idx = Self::target_slot_index(
                drop_local,
                container_rect_for_drop,
                self.squares.len() + 1,
            );
            let insert_idx = target_idx.min(self.squares.len());
            self.squares.insert(insert_idx, transfer.square);
        }

        for sq in reclaimed_squares {
            self.squares.push(sq);
        }

        let is_cursor_inside_this_window = cursor_px[0] >= window_rect_px[0]
            && cursor_px[0] <= window_rect_px[2]
            && cursor_px[1] >= window_rect_px[1]
            && cursor_px[1] <= window_rect_px[3];

        let ctx = ui.ctx().clone();

        // 5. Отрисовка интерфейса
        egui::Panel::top("top_panel")
            .frame(egui::Frame::side_top_panel(ui.style()).inner_margin(10.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(format!("Окно #{:04X}", self.window_id & 0xFFFF));
                    ui.separator();
                    ui.label(format!("Квадратов: {}", self.squares.len()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("+ Добавить квадрат").clicked() {
                            self.squares.push(Square::new_random());
                        }
                        if ui.button("Перемешать").clicked() {
                            let mut rng = rand::rng();
                            let len = self.squares.len();
                            for i in 0..len {
                                let j = rng.random_range(i..len);
                                self.squares.swap(i, j);
                            }
                        }
                    });
                });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            ui.label(
                "Перетаскивайте квадраты мышью внутри контейнера или между двумя открытыми окнами (.exe):",
            );
            ui.add_space(6.0);

            let available = ui.available_size();
            let (outer_rect, _) = ui.allocate_exact_size(available, Sense::hover());

            let container_stroke = if active_drag_snapshot.is_some() && is_cursor_inside_this_window
            {
                Stroke::new(2.0_f32, Color32::from_rgb(59, 130, 246))
            } else {
                Stroke::new(1.5_f32, Color32::from_gray(70))
            };

            ui.painter().rect(
                outer_rect,
                CornerRadius::same(12),
                Color32::from_rgb(28, 30, 36),
                container_stroke,
                egui::StrokeKind::Inside,
            );

            let inner_rect = outer_rect.shrink(16.0);
            self.last_container_rect = Some(inner_rect);

            let mut start_drag_from_index: Option<usize> = None;
            match &active_drag_snapshot {
                Some(drag) if drag.source_window_id == self.window_id => {
                    let n = self.squares.len();
                    let hover_slot = if is_cursor_inside_this_window {
                        Some(Self::target_slot_index(local_cursor_pos, inner_rect, n))
                    } else {
                        None
                    };

                    let mut remaining: Vec<(usize, &Square)> = self
                        .squares
                        .iter()
                        .enumerate()
                        .filter(|&(idx, _)| idx != drag.source_index)
                        .collect();

                    if let Some(target_idx) = hover_slot {
                        for slot_idx in 0..n {
                            let rect = Self::slot_rect(slot_idx, inner_rect);
                            if slot_idx == target_idx {
                                ui.painter().rect(
                                    rect,
                                    CornerRadius::same(10),
                                    Color32::from_rgba_unmultiplied(59, 130, 246, 35),
                                    Stroke::new(2.0_f32, Color32::from_rgb(96, 165, 250)),
                                    egui::StrokeKind::Inside,
                                );
                            } else if !remaining.is_empty() {
                                let (_, sq) = remaining.remove(0);
                                Self::draw_square(ui.painter(), rect, sq, 1.0, false);
                            }
                        }
                    } else {
                        for (idx, sq) in self.squares.iter().enumerate() {
                            let rect = Self::slot_rect(idx, inner_rect);
                            let alpha = if idx == drag.source_index { 0.25 } else { 1.0 };
                            Self::draw_square(ui.painter(), rect, sq, alpha, false);
                        }
                    }
                }
                Some(_drag) if is_cursor_inside_this_window => {
                    let total_slots = self.squares.len() + 1;
                    let target_idx =
                        Self::target_slot_index(local_cursor_pos, inner_rect, total_slots);
                    let mut iter = self.squares.iter();

                    for slot_idx in 0..total_slots {
                        let rect = Self::slot_rect(slot_idx, inner_rect);
                        if slot_idx == target_idx {
                            ui.painter().rect(
                                rect,
                                CornerRadius::same(10),
                                Color32::from_rgba_unmultiplied(16, 185, 129, 45),
                                Stroke::new(2.5_f32, Color32::from_rgb(52, 211, 153)),
                                egui::StrokeKind::Inside,
                            );
                        } else if let Some(sq) = iter.next() {
                            Self::draw_square(ui.painter(), rect, sq, 1.0, false);
                        }
                    }
                }
                _ => {
                    if self.squares.is_empty() {
                        ui.painter().text(
                            inner_rect.center(),
                            Align2::CENTER_CENTER,
                            "Контейнер пуст — перетащите сюда квадрат из другого окна\nили нажмите «+ Добавить квадрат»",
                            FontId::proportional(16.0),
                            Color32::from_gray(130),
                        );
                    }

                    for (idx, sq) in self.squares.iter().enumerate() {
                        let rect = Self::slot_rect(idx, inner_rect);
                        let resp = ui.interact(
                            rect,
                            ui.make_persistent_id(("square_slot", sq.id)),
                            Sense::click_and_drag(),
                        );
                        let draw_rect = if resp.hovered() {
                            rect.expand(2.0)
                        } else {
                            rect
                        };
                        Self::draw_square(ui.painter(), draw_rect, sq, 1.0, resp.hovered());

                        if resp.hovered() {
                            ctx.set_cursor_icon(egui::CursorIcon::Grab);
                        }

                        if resp.drag_started() || (resp.dragged() && active_drag_snapshot.is_none())
                        {
                            start_drag_from_index = Some(idx);
                        }
                    }
                }
            }

            if let Some(drag) = &active_drag_snapshot {
                if is_cursor_inside_this_window {
                    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                    let floating_rect =
                        Rect::from_center_size(local_cursor_pos, Vec2::splat(SQUARE_SIZE));
                    let layer_id = egui::LayerId::new(
                        egui::Order::Tooltip,
                        egui::Id::unique("floating_square"),
                    );
                    let top_painter = ctx.layer_painter(layer_id);
                    Self::draw_square(&top_painter, floating_rect, &drag.square, 0.92, true);
                }
            }

            if let Some(idx) = start_drag_from_index {
                if is_mouse_down && idx < self.squares.len() {
                    let sq = self.squares[idx].clone();
                    if let Some(ipc) = &mut self.ipc {
                        ipc.with_state(|state| {
                            state.active_drag = Some(ActiveDrag {
                                drag_id: rand::rng().random(),
                                source_window_id: my_id,
                                source_index: idx,
                                square: sq,
                                cursor_px,
                                updated_at_ms: now,
                            });
                        });
                    }
                }
            }
        });

        ui.ctx().request_repaint_after(Duration::from_millis(16));
    }
}

pub(super) fn run() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Квадраты (Drag & Drop между окнами)")
            .with_inner_size([600.0, 440.0])
            .with_min_inner_size([360.0, 260.0]),
        ..Default::default()
    };

    eframe::run_native(
        "eframe_squares",
        options,
        Box::new(|cc| Ok(Box::new(SquaresApp::new(cc)))),
    )
}
