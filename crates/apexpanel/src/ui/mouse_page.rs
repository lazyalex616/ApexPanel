//! "Fare" sayfasının Slint ↔ `EditState` bağlantısı. Sonraki sayfalar (profiller, pil, tuşlar)
//! aynı kalıbı ayrı dosyalarda izler: `install` geri çağrıları bağlar, `refresh` durumu arayüze yazar.

use super::{model, view, AppWindow, MouseState, Shell, StageRow};
use crate::config::{Profile, SLEEP_MAX_S};
use crate::ipc::PipeRequest;
use slint::{ComponentHandle, ModelRc, VecModel};
use std::rc::Rc;

/// Açılır listedeki tarama hızları (sıra, `rate-index`).
const RATES: [u32; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];
const DEBOUNCE_RANGE: (u8, u8) = (2, 10);
const LIFT_LAST: u8 = 2;

/// Seçili profili `f` ile değiştirir; değişiklik varsa `dirty` işaretler. Her durumda arayüz
/// durumdan yeniden yazılır (yuvarlanan değerler kutulara geri döner).
pub(super) fn change(sh: &Shell, f: impl FnOnce(&mut Profile)) {
    let sel = sh.state.borrow().selected.clone();
    change_named(sh, &sel, f);
}

/// Adı verilen profili `f` ile değiştirir (uzun süren bir okumanın cevabı geldiğinde seçim
/// değişmiş olabilir). Profil yoksa `false`; her durumda arayüz durumdan yeniden yazılır.
pub(super) fn change_named(sh: &Shell, name: &str, f: impl FnOnce(&mut Profile)) -> bool {
    let found = {
        let mut st = sh.state.borrow_mut();
        match st.cfg.profile(name) {
            Some(cur) => {
                let mut next = cur.clone();
                f(&mut next);
                if next != *cur {
                    st.edit_profile(name, |p| *p = next);
                }
                true
            }
            None => false,
        }
    };
    sh.refresh_all();
    found
}

/// `read_mouse` cevabını (profil JSON'u) seçili profile işler; ad ve tuş atamalarına dokunmaz.
fn fill_from_mouse(p: &mut Profile, m: Profile) {
    p.dpi_stages = m.dpi_stages;
    p.xy_dpi = m.xy_dpi;
    p.dpi_stages_y = m.dpi_stages_y;
    p.stage_colors = m.stage_colors;
    p.stage_color_mask = m.stage_color_mask;
    p.active_stage = m.active_stage;
    p.report_rate_hz = m.report_rate_hz;
    p.debounce_ms = m.debounce_ms;
    p.lift_cutoff = m.lift_cutoff;
    p.angle_snap = m.angle_snap;
    p.sleep_s = m.sleep_s;
    p.x_sensitivity = m.x_sensitivity;
    p.y_sensitivity = m.y_sensitivity;
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MouseSnapshot {
    dpi_stages: Vec<u32>,
    xy_dpi: Option<bool>,
    dpi_stages_y: Vec<u32>,
    stage_colors: Vec<[u8; 3]>,
    stage_color_mask: Option<u8>,
    active_stage: u8,
    report_rate_hz: u32,
    debounce_ms: u8,
    lift_cutoff: u8,
    angle_snap: bool,
    sleep_s: Option<u16>,
    x_sensitivity: Option<u8>,
    y_sensitivity: Option<u8>,
}

impl MouseSnapshot {
    fn from_profile(p: &Profile) -> Self {
        Self {
            dpi_stages: p.dpi_stages.clone(),
            xy_dpi: p.xy_dpi,
            dpi_stages_y: p.dpi_stages_y.clone(),
            stage_colors: p.stage_colors.clone(),
            stage_color_mask: p.stage_color_mask,
            active_stage: p.active_stage,
            report_rate_hz: p.report_rate_hz,
            debounce_ms: p.debounce_ms,
            lift_cutoff: p.lift_cutoff,
            angle_snap: p.angle_snap,
            sleep_s: p.sleep_s,
            x_sensitivity: p.x_sensitivity,
            y_sensitivity: p.y_sensitivity,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadGuard {
    Apply,
    Missing,
    Changed,
}

fn mouse_spin_draft_matches(pending: Option<&model::PendingSpin>, target: &str) -> bool {
    matches!(
        pending.map(|p| &p.target),
        Some(
            model::SpinTarget::MouseStage { profile, .. }
                | model::SpinTarget::MouseStageY { profile, .. }
                | model::SpinTarget::MouseSleep { profile }
                | model::SpinTarget::MouseSensX { profile }
                | model::SpinTarget::MouseSensY { profile }
        ) if profile == target
    )
}

fn read_guard(
    original: Option<&MouseSnapshot>,
    current: Option<&MouseSnapshot>,
    has_target_spin_draft: bool,
) -> ReadGuard {
    match (original, current) {
        (_, None) => ReadGuard::Missing,
        (Some(a), Some(b)) if a == b && !has_target_spin_draft => ReadGuard::Apply,
        _ => ReadGuard::Changed,
    }
}

pub fn install(sh: &Rc<Shell>, win: &AppWindow) {
    let g = win.global::<MouseState>();
    g.set_stages(ModelRc::new(VecModel::<StageRow>::default()));

    let s = sh.clone();
    g.on_profile_selected(move |i| s.select_profile(i));
    let s = sh.clone();
    g.on_stage_changed(move |i, v| {
        let idx = i.max(0) as usize;
        let profile = s.state.borrow().selected.clone();
        s.clear_spin_if(&model::SpinTarget::MouseStage {
            profile,
            index: idx,
        });
        change(&s, |p| model::set_stage(p, idx, v.max(0) as u32));
    });
    let s = sh.clone();
    g.on_stage_draft(move |i, text| {
        let profile = s.state.borrow().selected.clone();
        s.set_spin_draft(
            model::SpinTarget::MouseStage {
                profile,
                index: i.max(0) as usize,
            },
            text.as_str(),
            model::DPI_MIN as i32,
            model::DPI_MAX as i32,
        );
    });
    let s = sh.clone();
    g.on_stage_slid(move |i, pos| {
        let idx = i.max(0) as usize;
        let profile = s.state.borrow().selected.clone();
        s.clear_spin_if(&model::SpinTarget::MouseStage {
            profile,
            index: idx,
        });
        change(&s, |p| {
            model::set_stage(p, idx, view::slider_to_dpi(pos))
        });
    });
    let s = sh.clone();
    g.on_stage_activated(move |i| {
        let idx = i.max(0) as usize;
        change(&s, |p| {
            if p.dpi_stages.get(idx).copied().unwrap_or(0) != 0 {
                p.active_stage = idx as u8;
            }
        });
    });
    let s = sh.clone();
    g.on_stage_added(move || {
        s.commit_pending_spin();
        let mut err = None;
        change(&s, |p| err = model::add_stage(p).err());
        if let Some(e) = err {
            s.info(e, true);
        }
    });
    let s = sh.clone();
    g.on_rate_selected(move |i| {
        change(&s, |p| {
            if let Some(&hz) = RATES.get(i.max(0) as usize) {
                p.report_rate_hz = hz;
            }
        });
    });
    let s = sh.clone();
    g.on_debounce_changed(move |v| {
        let (lo, hi) = DEBOUNCE_RANGE;
        change(&s, |p| {
            p.debounce_ms = v.clamp(i32::from(lo), i32::from(hi)) as u8
        });
    });
    let s = sh.clone();
    g.on_lift_selected(move |i| {
        change(&s, |p| {
            p.lift_cutoff = i.clamp(0, i32::from(LIFT_LAST)) as u8
        });
    });
    let s = sh.clone();
    g.on_angle_toggled(move |on| change(&s, |p| p.angle_snap = on));
    let s = sh.clone();
    g.on_sleep_changed(move |v| {
        let profile = s.state.borrow().selected.clone();
        s.clear_spin_if(&model::SpinTarget::MouseSleep { profile });
        change(&s, |p| {
            p.sleep_s = Some(v.clamp(0, i32::from(SLEEP_MAX_S)) as u16)
        });
    });
    let s = sh.clone();
    g.on_sleep_draft(move |text| {
        let profile = s.state.borrow().selected.clone();
        s.set_spin_draft(
            model::SpinTarget::MouseSleep { profile },
            text.as_str(),
            0,
            i32::from(SLEEP_MAX_S),
        );
    });
    let s = sh.clone();
    g.on_sleep_cleared(move || {
        let profile = s.state.borrow().selected.clone();
        s.clear_spin_if(&model::SpinTarget::MouseSleep { profile });
        change(&s, |p| p.sleep_s = None);
    });
    let s = sh.clone();
    g.on_xy_dpi_toggled(move |on| {
        s.commit_pending_spin();
        change(&s, |p| model::set_xy_dpi(p, on));
    });
    let s = sh.clone();
    g.on_stage_y_changed(move |i, v| {
        let idx = i.max(0) as usize;
        let profile = s.state.borrow().selected.clone();
        s.clear_spin_if(&model::SpinTarget::MouseStageY {
            profile,
            index: idx,
        });
        change(&s, |p| model::set_stage_y(p, idx, v.max(0) as u32));
    });
    let s = sh.clone();
    g.on_stage_y_draft(move |i, text| {
        let profile = s.state.borrow().selected.clone();
        s.set_spin_draft(
            model::SpinTarget::MouseStageY {
                profile,
                index: i.max(0) as usize,
            },
            text.as_str(),
            model::DPI_MIN as i32,
            model::DPI_MAX as i32,
        );
    });
    let s = sh.clone();
    g.on_stage_slot_toggled(move |i, on| {
        s.commit_pending_spin();
        let idx = i.max(0) as usize;
        let mut err = None;
        change(&s, |p| err = model::toggle_stage_slot(p, idx, on).err());
        if let Some(e) = err {
            s.info(e, true);
        }
    });
    let s = sh.clone();
    g.on_stage_color_picked(move |i, r, g, b| {
        let idx = i.max(0) as usize;
        let rgb = [r, g, b].map(|c| c.clamp(0, 255) as u8);
        change(&s, |p| model::set_stage_color(p, idx, rgb));
    });
    let s = sh.clone();
    g.on_sens_toggled(move |on| {
        s.commit_pending_spin();
        change(&s, |p| {
            if on {
                let x = p.x_sensitivity.unwrap_or(100).clamp(1, 200);
                let y = p.y_sensitivity.unwrap_or(100).clamp(1, 200);
                p.x_sensitivity = Some(x);
                p.y_sensitivity = Some(y);
            } else {
                p.x_sensitivity = None;
                p.y_sensitivity = None;
            }
        });
    });
    let s = sh.clone();
    g.on_sens_x_changed(move |v| {
        let profile = s.state.borrow().selected.clone();
        s.clear_spin_if(&model::SpinTarget::MouseSensX { profile });
        let (lo, hi) = model::SENSITIVITY_RANGE;
        change(&s, |p| {
            let clamped = v.clamp(lo, hi) as u8;
            p.x_sensitivity = Some(clamped);
            if p.y_sensitivity.is_none() {
                p.y_sensitivity = Some(100);
            }
        });
    });
    let s = sh.clone();
    g.on_sens_x_draft(move |text| {
        let profile = s.state.borrow().selected.clone();
        let (lo, hi) = model::SENSITIVITY_RANGE;
        s.set_spin_draft(model::SpinTarget::MouseSensX { profile }, text.as_str(), lo, hi);
    });
    let s = sh.clone();
    g.on_sens_y_changed(move |v| {
        let profile = s.state.borrow().selected.clone();
        s.clear_spin_if(&model::SpinTarget::MouseSensY { profile });
        let (lo, hi) = model::SENSITIVITY_RANGE;
        change(&s, |p| {
            let clamped = v.clamp(lo, hi) as u8;
            p.y_sensitivity = Some(clamped);
            if p.x_sensitivity.is_none() {
                p.x_sensitivity = Some(100);
            }
        });
    });
    let s = sh.clone();
    g.on_sens_y_draft(move |text| {
        let profile = s.state.borrow().selected.clone();
        let (lo, hi) = model::SENSITIVITY_RANGE;
        s.set_spin_draft(model::SpinTarget::MouseSensY { profile }, text.as_str(), lo, hi);
    });

    let s = sh.clone();
    g.on_read_clicked(move || {
        let Some(win) = s.win.upgrade() else { return };
        if win.global::<MouseState>().get_reading() {
            return;
        }
        s.commit_pending_spin();
        // Okuma sürerken seçim ya da fare ayarları değişebilir: istek anındaki profil ve fare alanlarını sakla;
        // hiç profil yokken başlatıldıysa yeni yerel varsayılan profil oluşturulur.
        let (target, original, started_empty) = {
            let st = s.state.borrow();
            let started_empty = st.cfg.profiles.is_empty();
            let target = st.selected.clone();
            let original = st.cfg.profile(&target).map(MouseSnapshot::from_profile);
            (target, original, started_empty)
        };
        if !started_empty && original.is_none() {
            return;
        }
        win.global::<MouseState>().set_reading(true);
        s.request(PipeRequest::ReadMouse, move |sh, res| {
            if let Some(win) = sh.win.upgrade() {
                win.global::<MouseState>().set_reading(false);
            }
            match Shell::ok_data(res).and_then(|d| {
                serde_json::from_value::<Profile>(d).map_err(|e| match crate::i18n::locale() {
                    crate::i18n::Locale::En => format!("Unexpected response: {e}"),
                    crate::i18n::Locale::ZhCn => format!("响应格式异常：{e}"),
                    crate::i18n::Locale::Tr => format!("Beklenmeyen cevap: {e}"),
                })
            }) {
                Ok(m) => {
                    let ok_msg = crate::i18n::pick(
                        "Mouse settings read.",
                        "已读取鼠标设置。",
                        "Fare ayarları okundu.",
                    );
                    if started_empty {
                        if sh.state.borrow().cfg.profiles.is_empty() {
                            sh.state.borrow_mut().import_first_profile(m);
                            sh.refresh_all();
                            sh.info(ok_msg, false);
                        } else {
                            sh.info(
                                crate::i18n::pick(
                                    "Read settings discarded: profiles changed in the meantime.",
                                    "未应用读取结果：配置列表在此期间已变化。",
                                    "Okunan ayarlar uygulanmadı: bu sırada profiller değişti.",
                                ),
                                true,
                            );
                        }
                        return;
                    }
                    let missing_msg = || match crate::i18n::locale() {
                        crate::i18n::Locale::En => {
                            format!("Read settings discarded: profile \"{target}\" no longer exists.")
                        }
                        crate::i18n::Locale::ZhCn => {
                            format!("未应用读取结果：配置“{target}”已不存在。")
                        }
                        crate::i18n::Locale::Tr => {
                            format!("Okunan ayarlar uygulanmadı: \"{target}\" profili artık yok.")
                        }
                    };
                    let current = sh
                        .state
                        .borrow()
                        .cfg
                        .profile(&target)
                        .map(MouseSnapshot::from_profile);
                    let has_draft =
                        mouse_spin_draft_matches(sh.pending_spin.borrow().as_ref(), &target);
                    match read_guard(original.as_ref(), current.as_ref(), has_draft) {
                        ReadGuard::Missing => {
                            sh.info(missing_msg(), true);
                            return;
                        }
                        ReadGuard::Changed => {
                            let msg = match crate::i18n::locale() {
                                crate::i18n::Locale::En => format!(
                                    "Read settings discarded: settings for profile \"{target}\" changed in the meantime."
                                ),
                                crate::i18n::Locale::ZhCn => format!(
                                    "未应用读取结果：配置“{target}”的参数在此期间已修改。"
                                ),
                                crate::i18n::Locale::Tr => format!(
                                    "Okunan ayarlar uygulanmadı: \"{target}\" profilinin ayarları bu sırada değişti."
                                ),
                            };
                            sh.info(msg, true);
                            return;
                        }
                        ReadGuard::Apply => {}
                    }
                    let on_mouse_target = sh.state.borrow().selected == target
                        && sh
                            .win
                            .upgrade()
                            .is_some_and(|w| w.global::<super::ShellState>().get_page() == 1);
                    if on_mouse_target
                        && mouse_spin_draft_matches(sh.pending_spin.borrow().as_ref(), &target)
                    {
                        sh.reset_spin_inputs();
                    }
                    if change_named(sh, &target, |p| fill_from_mouse(p, m)) {
                        sh.info(ok_msg, false);
                    } else {
                        sh.info(missing_msg(), true);
                    }
                }
                Err(e) => {
                    let err_msg = match crate::i18n::locale() {
                        crate::i18n::Locale::En => format!("Could not read from mouse: {e}"),
                        crate::i18n::Locale::ZhCn => format!("无法从鼠标读取：{e}"),
                        crate::i18n::Locale::Tr => format!("Fareden okunamadı: {e}"),
                    };
                    sh.info(err_msg, true);
                }
            }
        });
    });
}

/// Durumu arayüze yazar (yalnızca değişen değerler dokunulur).
pub fn refresh(win: &AppWindow, loaded: bool, names: &[String], selected: &str, p: Option<&Profile>) {
    let g = win.global::<MouseState>();
    g.set_loaded(loaded);
    g.set_ready(p.is_some());
    super::sync_profile_list(
        g.get_profile_names(),
        |m| g.set_profile_names(m),
        |i| g.set_profile_index(i),
        names,
        selected,
    );

    let default = Profile::default();
    let p = p.unwrap_or(&default);
    let stages: &[u32] = if names.is_empty() { &[] } else { &p.dpi_stages };
    let enabled_n = apex_proto::enabled_stage_count(stages);
    let xy_on = p.is_xy_dpi_independent();
    let eff_y = xy_on.then(|| p.effective_stages_y()).flatten();
    let col_mask = p.effective_color_mask();
    g.set_xy_dpi(xy_on);
    if g.get_color_stage() >= stages.len() as i32
        || usize::try_from(g.get_color_stage())
            .ok()
            .and_then(|i| stages.get(i))
            .copied()
            .unwrap_or(0)
            == 0
    {
        g.set_color_stage(-1);
    }

    let stage_rows: Vec<StageRow> = stages
        .iter()
        .enumerate()
        .map(|(i, &d)| {
            let shown_x = if d == 0 { 800 } else { d };
            let shown_y = eff_y
                .as_ref()
                .and_then(|ys| ys.get(i).copied())
                .filter(|&y| y != 0)
                .unwrap_or(shown_x);
            let rgb = if (col_mask & (1u8 << i)) != 0 {
                p.stage_colors
                    .get(i)
                    .copied()
                    .unwrap_or(apex_proto::DEFAULT_STAGE_COLORS[i])
            } else {
                apex_proto::DEFAULT_STAGE_COLORS[i]
            };
            StageRow {
                dpi: shown_x as i32,
                dpi_y: shown_y as i32,
                pos: view::dpi_to_slider(shown_x),
                slot_enabled: d != 0,
                color_r: i32::from(rgb[0]),
                color_g: i32::from(rgb[1]),
                color_b: i32::from(rgb[2]),
            }
        })
        .collect();
    super::sync_model(g.get_stages(), &stage_rows);
    g.set_active_stage(i32::from(p.active_stage));
    g.set_can_add_stage(enabled_n < crate::config::MAX_STAGES);
    g.set_can_remove_stage(enabled_n > 1);
    g.set_rate_index(
        RATES
            .iter()
            .position(|&r| r == p.report_rate_hz)
            .map_or(3, |i| i as i32),
    );
    let (lo, hi) = DEBOUNCE_RANGE;
    let db = i32::from(p.debounce_ms.clamp(lo, hi));
    g.set_debounce(db);
    g.set_debounce_f(db as f32);
    g.set_lift_index(i32::from(p.lift_cutoff.min(LIFT_LAST)));
    g.set_angle_snap(p.angle_snap);
    g.set_sleep_set(p.sleep_s.is_some());
    g.set_sleep_s(i32::from(p.sleep_s.unwrap_or(0)));
    let sens_set = p.x_sensitivity.is_some() || p.y_sensitivity.is_some();
    g.set_sens_set(sens_set);
    g.set_sens_x(i32::from(p.x_sensitivity.unwrap_or(100)));
    g.set_sens_y(i32::from(p.y_sensitivity.unwrap_or(100)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_read_guard_protects_edits_and_target_drafts_while_ignoring_key_changes() {
        let base = Profile {
            name: "Oyun".into(),
            dpi_stages: vec![800, 1600],
            active_stage: 1,
            report_rate_hz: 1000,
            debounce_ms: 4,
            lift_cutoff: 1,
            angle_snap: false,
            sleep_s: Some(300),
            keys: vec!["01 00 F0 00".into(); 6],
            ..Profile::default()
        };
        let snap = MouseSnapshot::from_profile(&base);
        assert_eq!(read_guard(Some(&snap), Some(&snap), false), ReadGuard::Apply);
        assert_eq!(read_guard(Some(&snap), None, false), ReadGuard::Missing);
        assert_eq!(read_guard(None, None, false), ReadGuard::Missing);
        assert_eq!(read_guard(None, Some(&snap), false), ReadGuard::Changed);
        assert_eq!(
            read_guard(Some(&snap), Some(&snap), true),
            ReadGuard::Changed,
            "uncommitted SpinBox draft on target profile must block stale overwrite"
        );

        // Key-only edits do not block mouse settings readback, and fill_from_mouse preserves keys.
        let mut keys_edited = base.clone();
        keys_edited.keys.clear();
        let keys_snap = MouseSnapshot::from_profile(&keys_edited);
        assert_eq!(
            read_guard(Some(&snap), Some(&keys_snap), false),
            ReadGuard::Apply
        );

        // Any mouse setting edit rejects a late reply.
        let mut dpi_edited = base.clone();
        dpi_edited.dpi_stages[0] = 1200;
        assert_eq!(
            read_guard(
                Some(&snap),
                Some(&MouseSnapshot::from_profile(&dpi_edited)),
                false,
            ),
            ReadGuard::Changed
        );

        // SpinBox draft matching only flags drafts belonging to the target profile's mouse controls.
        let target_stage = model::PendingSpin {
            target: model::SpinTarget::MouseStage {
                profile: "Oyun".into(),
                index: 0,
            },
            value: 1600,
        };
        let other_stage = model::PendingSpin {
            target: model::SpinTarget::MouseStage {
                profile: "Ofis".into(),
                index: 0,
            },
            value: 1600,
        };
        let switch_delay = model::PendingSpin {
            target: model::SpinTarget::SwitchDelay,
            value: 500,
        };
        assert!(mouse_spin_draft_matches(Some(&target_stage), "Oyun"));
        assert!(!mouse_spin_draft_matches(Some(&other_stage), "Oyun"));
        assert!(!mouse_spin_draft_matches(Some(&switch_delay), "Oyun"));
        assert!(!mouse_spin_draft_matches(None, "Oyun"));

        let mut target = keys_edited;
        let incoming = Profile {
            name: "Farklı".into(),
            dpi_stages: vec![400, 3200],
            xy_dpi: Some(true),
            dpi_stages_y: vec![0, 3600],
            stage_colors: vec![[1, 2, 3], [4, 5, 6]],
            stage_color_mask: None,
            active_stage: 0,
            report_rate_hz: 4000,
            debounce_ms: 2,
            lift_cutoff: 2,
            angle_snap: true,
            sleep_s: None,
            x_sensitivity: Some(120),
            y_sensitivity: Some(95),
            keys: vec!["FF FF FF FF".into(); 6],
        };
        fill_from_mouse(&mut target, incoming);
        assert_eq!(target.name, "Oyun");
        assert!(target.keys.is_empty());
        assert_eq!(target.dpi_stages, vec![400, 3200]);
        assert_eq!(target.dpi_stages_y, vec![0, 3600]);
        assert_eq!(target.stage_colors, vec![[1, 2, 3], [4, 5, 6]]);
        assert_eq!(target.report_rate_hz, 4000);
        assert_eq!(target.sleep_s, None);
        assert_eq!(target.x_sensitivity, Some(120));
        assert_eq!(target.y_sensitivity, Some(95));
    }
}
