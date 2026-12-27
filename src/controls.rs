use crate::{config::Codec, keys::Binding, *};
pub const NAV: usize = 100;
pub const ROW: usize = 110;
pub const LAST: usize = 119;
pub const RESET: usize = 120;
pub const RESUME: usize = 121;
const HEIGHTS: [u32; 5] = [0, 720, 1080, 1440, 2160];

pub fn trim_hint() -> String {
    tr(
        "Drag edges to trim · Click to seek · Space to play",
        "Тяните края для обрезки · Клик для перемотки · Пробел для пуска",
    )
    .into()
}
pub fn page(i: usize) -> &'static str {
    [
        tr("Replay", "Повтор"),
        tr("Video", "Видео"),
        tr("Audio", "Звук"),
        tr("Controls", "Клавиши"),
        tr("Library", "Клипы"),
    ][i]
}
pub fn label(page: usize, i: usize) -> &'static str {
    match page {
        1 => [
            tr("Video codec", "Видеокодек"),
            tr("Resolution", "Разрешение"),
            tr("Adaptive FPS", "Адаптивный FPS"),
            tr("Custom FPS", "Частота кадров"),
            tr("Bitrate · Mbps", "Битрейт · Мбит/с"),
            tr("Capture target", "Что записывать"),
            tr("Game profile", "Профиль игры"),
            tr("Auto record games", "Автозапись игр"),
            tr("Recording mode", "Режим записи"),
            tr("Saved profiles", "Профили игр"),
        ][i],
        2 => [
            tr("Playback", "Воспроизведение"),
            tr("Playback volume", "Громкость звука"),
            "Discord",
            tr("Discord volume", "Громкость Discord"),
            tr("Microphone", "Микрофон"),
            tr("Mic volume", "Громкость микрофона"),
            tr("Noise reduction", "Шумоподавление"),
            "Push-to-talk",
            tr("Exclude from system", "Исключить из звука"),
            tr("Audio tracks", "Аудиодорожки"),
        ][i],
        3 => [
            tr("Show settings", "Открыть настройки"),
            tr("Save replay", "Сохранить повтор"),
            tr("Start / stop", "Старт / стоп"),
            tr("Last 15 seconds", "Последние 15 секунд"),
            tr("Last minute", "Последняя минута"),
            tr("Last 5 minutes", "Последние 5 минут"),
            "Push-to-talk",
            tr("Panel settings", "Настройки панели"),
            tr("Panel and toast", "Панель и уведомления"),
            tr("Sound alerts", "Звуки уведомлений"),
        ][i],
        4 => "",
        _ => "",
    }
}

pub fn value(v: &View, i: usize) -> String {
    let s = v.s;
    let o = &v.options;
    if let Some((id, digits)) = &v.entry
        && *id == i
    {
        return format!("{digits}  ▏");
    }
    if v.binding == Some(i) {
        return tr("Press keys…", "Нажмите клавиши…").into();
    }
    let flag = |on| {
        if on {
            tr("✓   On", "✓   Вкл").to_string()
        } else {
            tr("Off", "Выкл").to_string()
        }
    };
    match (v.page, i) {
        (1, 0) => format!("{}  ▾", s.codec.label()),
        (1, 1) => {
            if s.height == 0 {
                tr("Native", "Исходное").into()
            } else {
                format!("{} × {}", s.height * 16 / 9, s.height)
            }
        }
        (1, 2) => flag(s.adaptive),
        (1, 3) => s.fps.to_string(),
        (1, 4) => s.mbps.to_string(),
        (1, 5) => o
            .game
            .as_deref()
            .map(apps::name)
            .unwrap_or_else(|| tr("Display  ▾", "Экран  ▾").into()),
        (1, 6) => tr("Save for this game", "Сохранить для игры").into(),
        (1, 7) => flag(o.automatic),
        (1, 8) => if s.continuous {
            tr("Continuous", "Непрерывная")
        } else {
            tr("Instant replay", "Мгновенный повтор")
        }
        .into(),
        (1, 9) => tr_format!("Manage ({})  ▾", "Управление ({})  ▾", o.profiles.len()),
        (2, 0) => {
            if !s.sound {
                flag(false)
            } else if s.game_audio {
                tr("Game only", "Только игра").into()
            } else {
                tr("System", "Система").into()
            }
        }
        (2, 1 | 3 | 5) => format!("{} %", s.levels[i / 2]),
        (2, 2) => flag(s.discord),
        (2, 4) => flag(s.mic),
        (2, 6) => flag(s.noise),
        (2, 7) => {
            if s.ptt {
                format!("✓   {}", Binding(0, s.talk_key).label())
            } else {
                flag(false)
            }
        }
        (2, 8) => o
            .exclude
            .as_deref()
            .map(apps::name)
            .unwrap_or_else(|| tr("None  ▾", "Нет  ▾").into()),
        (2, 9) => if s.split {
            tr("Mix + separate", "Микс + раздельные")
        } else {
            tr("Mix", "Микс")
        }
        .into(),
        (3, 0..=5) => {
            let b = o.bindings.0[i];
            if b.1 != 0 && !v.registered[i] {
                tr_format!("Busy · {}", "Занято · {}", b.label())
            } else {
                b.label()
            }
        }
        (3, 6) => Binding(0, s.talk_key).label(),
        (3, 8) => corners()[o.corner.min(3) as usize].into(),
        (3, 9) => {
            let mode = s.chime.then_some(o.alerts);
            format!("{}  ▾", alert_label(mode))
        }
        (4, 0) => v
            .gallery
            .file
            .as_deref()
            .map(apps::name)
            .unwrap_or_else(|| tr("Choose clip  ▾", "Выбрать клип  ▾").into()),
        (4, 1) => tr("Previous", "Назад").into(),
        (4, 2) => if v.gallery.playing {
            tr("Pause", "Пауза")
        } else {
            tr("Play selection", "Смотреть фрагмент")
        }
        .into(),
        (4, 3) => tr("Next", "Далее").into(),
        (4, 4) => tr("Reset", "Сброс").into(),
        (4, 5) => tr("Open in player", "Открыть в плеере").into(),
        (4, 6) => tr("Replace original…", "Заменить оригинал…").into(),
        (4, 7) => tr_format!(
            "Trim range {} – {}",
            "Границы {} – {}",
            editor::time(v.gallery.range.start),
            editor::time(v.gallery.range.end)
        ),
        (4, 8) => tr("Save a copy", "Сохранить копию").into(),
        (4, 9) => {
            if o.quota == 0 {
                tr("Limit · Off", "Лимит · Нет").into()
            } else {
                tr_format!("Limit · {} GB", "Лимит · {} ГБ", o.quota)
            }
        }
        _ => String::new(),
    }
}
fn alert_label(mode: Option<sounds::Filter>) -> &'static str {
    match mode {
        Some(sounds::Filter::All) => tr("All sounds", "Все сигналы"),
        Some(sounds::Filter::Saves) => tr("Save only", "Только сохранение"),
        Some(sounds::Filter::Replay) => tr("Start / stop only", "Только старт и стоп"),
        None => tr("Off", "Выкл"),
    }
}

fn corners() -> [&'static str; 4] {
    [
        tr("Top right", "Справа вверху"),
        tr("Top left", "Слева вверху"),
        tr("Bottom right", "Справа внизу"),
        tr("Bottom left", "Слева внизу"),
    ]
}
pub fn enabled(v: &View, i: usize) -> bool {
    if v.picking {
        return false;
    }
    match (v.page, i) {
        (3, 6) => !v.active,
        (3, _) => true,
        (4, _) if v.saving => false,
        (4, 9) => !v.active,
        (4, 4 | 6 | 8) => v.gallery.range.changed(),
        (4, 2 | 7) => v.gallery.media.is_some(),
        (4, 1) => v.gallery.index > 0,
        (4, 3) => v.gallery.index + 1 < v.gallery.items.len(),
        (4, 0) => v.folder.is_some() && !v.saving,
        (4, _) => v.gallery.file.is_some() && !v.saving,
        (1, 6) => !v.active && v.options.game.is_some(),
        (1, 9) => !v.active && !v.options.profiles.is_empty(),
        (2, 8) => !v.active && !v.s.game_audio,
        _ => !v.active,
    }
}
impl App {
    pub fn edit(&mut self, id: usize) -> Result<()> {
        self.view.entry = None;
        self.view.binding = None;
        if id < ROW {
            self.pause_preview();
            if id - NAV != 4 {
                self.viewer = None;
                self.view.gallery = Default::default();
            }
            self.view.page = id - NAV;
            self.view.notice = match self.view.page {
                1 => tr(
                    "Game capture and scaling require FFmpeg 9.1",
                    "Для захвата игр и масштаба нужен FFmpeg 9.1",
                )
                .into(),
                2 => tr(
                    "App audio requires Windows 11",
                    "Для звука приложений нужна Windows 11",
                )
                .into(),
                3 => tr(
                    "Click to rebind · Backspace clears · Esc cancels",
                    "Нажмите для смены · Backspace сбросит · Esc отменит",
                )
                .into(),
                4 => trim_hint(),
                _ => self.hint(),
            };
            if self.view.page == 4 {
                self.browse(false)?;
            }
            return Ok(());
        }
        let i = id - ROW;
        if !enabled(&self.view, i) {
            return Ok(());
        }
        let menu = |options: &[String]| self.window.choose(id, options);
        let s = &mut self.view.s;
        let o = &mut self.view.options;
        match (self.view.page, i) {
            (1, 0) => {
                let codecs = [Codec::H264, Codec::Hevc, Codec::Av1];
                if let Some(j) = menu(&codecs.map(|c| c.label().into())) {
                    s.codec = codecs[j];
                }
            }
            (1, 1) => {
                if let Some(j) = menu(&HEIGHTS.map(|h| {
                    if h == 0 {
                        tr("Native", "Исходное").into()
                    } else {
                        format!("{} × {h}", h * 16 / 9)
                    }
                })) {
                    s.height = HEIGHTS[j];
                }
            }
            (1, 2) => s.adaptive = !s.adaptive,
            (1, 3 | 4) | (2, 1 | 3 | 5) | (4, 9) => {
                self.view.entry = Some((i, String::new()));
                self.view.notice = match (self.view.page, i) {
                    (1, 3) => "1 – 240 FPS",
                    (1, 4) => "1 – 150 Mbps",
                    (2, _) => "0 – 200 %",
                    _ => tr("GB · 0 for no limit", "ГБ · 0 без лимита"),
                }
                .to_string()
                    + "    ·    Enter / Esc";
                return Ok(());
            }
            (1, 5) | (2, 8) => {
                let mut apps = apps::list();
                apps.sort_by_key(|t| apps::name(&t.path));
                apps.dedup_by(|a, b| a.path == b.path);
                let mut names = vec![
                    if i == 5 {
                        tr("Display", "Экран")
                    } else {
                        tr("None", "Нет")
                    }
                    .into(),
                ];
                names.extend(apps.iter().map(|t| apps::name(&t.path)));
                if let Some(j) = menu(&names) {
                    let path = j.checked_sub(1).map(|k| apps[k].path.clone());
                    if i == 5 {
                        o.game = path;
                        if let Some(path) = &o.game {
                            if let Some(profile) = o.profiles.get(path) {
                                *s = config::Settings {
                                    language: s.language,
                                    chime: s.chime,
                                    ..*profile
                                };
                            } else {
                                s.game_audio = true;
                            }
                            s.both = false;
                        } else {
                            s.game_audio = false;
                        }
                    } else {
                        o.exclude = path;
                    }
                }
            }
            (1, 6) => {
                if let Some(path) = &o.game {
                    o.profiles.insert(path.clone(), *s);
                    self.view.notice = tr("Game profile saved", "Профиль сохранён").into();
                }
            }
            (1, 7) => o.automatic = !o.automatic,
            (1, 8) => s.continuous = !s.continuous,
            (1, 9) => {
                let paths: Vec<_> = o.profiles.keys().cloned().collect();
                if let Some(j) = menu(&paths.iter().map(|p| apps::name(p)).collect::<Vec<_>>()) {
                    let path = &paths[j];
                    match menu(&[
                        tr("Load profile", "Загрузить профиль").into(),
                        tr("Remove profile", "Удалить профиль").into(),
                    ]) {
                        Some(0) => {
                            *s = config::Settings {
                                language: s.language,
                                chime: s.chime,
                                ..o.profiles[path]
                            };
                            o.game = Some(path.clone());
                        }
                        Some(1)
                            if self
                                .window
                                .confirm(tr("Remove this profile?", "Удалить профиль?")) =>
                        {
                            o.profiles.remove(path);
                        }
                        _ => {}
                    }
                }
            }
            (2, 0) => {
                if let Some(j) = menu(&[
                    tr("Off", "Выкл").into(),
                    tr("System", "Система").into(),
                    tr("Game only", "Только игра").into(),
                ]) {
                    s.sound = j != 0;
                    s.game_audio = j == 2;
                }
            }
            (2, 2) => s.discord = !s.discord,
            (2, 4) => s.mic = !s.mic,
            (2, 6) => s.noise = !s.noise,
            (2, 7) => s.ptt = !s.ptt,
            (2, 9) => s.split = !s.split,
            (3, 0..=6) => {
                self.view.binding = Some(i);
                return Ok(());
            }
            (3, 8) => {
                if let Some(j) = menu(&corners().map(str::to_string)) {
                    o.corner = j as u8;
                }
            }
            (3, 9) => {
                use sounds::Filter::*;
                let modes = [Some(All), Some(Saves), Some(Replay), None];
                if let Some(j) = menu(&modes.map(|mode| alert_label(mode).into())) {
                    s.chime = modes[j].is_some();
                    if let Some(filter) = modes[j] {
                        o.alerts = filter;
                    }
                }
            }
            (4, 0) => return self.browse(true),
            (4, 1 | 3) => {
                self.select_clip(if i == 1 { -1 } else { 1 });
                return Ok(());
            }
            (4, 2) => {
                self.play_selection();
                return Ok(());
            }
            (4, 4) => {
                self.pause_preview();
                let g = &mut self.view.gallery;
                g.range = editor::Range::full(g.range.duration);
                self.show_frame(0);
                return Ok(());
            }
            (4, 5) => {
                self.pause_preview();
                if let Some(path) = &self.view.gallery.file {
                    self.window.play(path)?;
                }
                return Ok(());
            }
            (4, 6 | 8) => return self.trim(i == 6),
            _ => return Ok(()),
        }
        if self.view.page == 1
            && let Some(game) = &o.game
            && i == 5
        {
            self.view.notice = tr_format!("Window only · {}", "Только окно · {}", apps::name(game));
        }
        self.store()
    }

    pub fn input(&mut self, key: u32) -> Result<()> {
        if key == 27 {
            self.view.entry = None;
            self.view.binding = None;
            self.view.notice = self.hint();
            return Ok(());
        }
        if let Some(i) = self.view.binding {
            let binding = if key == 8 && i != 6 {
                Binding(0, 0)
            } else if let Some(b) = Binding::current(key) {
                b
            } else {
                return Ok(());
            };
            self.view.binding = None;
            if i == 6 {
                self.view.s.talk_key = key;
            } else {
                self.view.registered[i] =
                    self.view
                        .options
                        .bindings
                        .replace(self.window.0, i, binding)?;
                self.shortcuts();
            }
            self.store()?;
        } else if let Some((i, digits)) = &mut self.view.entry {
            match key {
                8 => {
                    digits.pop();
                }
                48..=57 | 96..=105 if digits.len() < 6 => {
                    digits.push((b'0' + (key % 48) as u8) as char)
                }
                13 => {
                    let Ok(n) = digits.parse::<u32>() else {
                        return Ok(());
                    };
                    match (self.view.page, *i) {
                        (1, 3) if (1..=240).contains(&n) => self.view.s.fps = n,
                        (1, 4) if (1..=150).contains(&n) => self.view.s.mbps = n,
                        (2, _) if n <= 200 => self.view.s.levels[*i / 2] = n as u16,
                        (4, 9) => self.view.options.quota = n as u64,
                        _ => {
                            digits.clear();
                            return Ok(());
                        }
                    }

                    self.view.entry = None;
                    self.view.notice = if self.view.page == 4 {
                        trim_hint()
                    } else {
                        self.hint()
                    };
                    self.store()?;
                }
                _ => {}
            }
        }
        Ok(())
    }
}
