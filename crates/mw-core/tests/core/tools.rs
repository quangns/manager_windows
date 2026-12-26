use mw_core::tools::*;

#[test]
fn parses_and_normalizes_hotkeys() {
    for (text, want) in [
        ("Ctrl+Alt+A", "Ctrl+Alt+A"), ("alt + ctrl + a", "Ctrl+Alt+A"), ("Win+Shift+S", "Shift+Win+S"), ("F9", "F9"),
        ("PrintScreen", "PrintScreen"), ("Ctrl+Shift+D1", "Ctrl+Shift+D1"),
    ] {
        let h = Hotkey::parse(text).unwrap();
        assert_eq!(h.to_string(), want);
        assert!(h.virtual_key().is_some(), "{text}");
    }
    // Thiếu phím bổ trợ (sẽ chặn việc gõ chữ), thiếu phím chính, hai phím chính.
    for bad in ["", "A", "Shift+A", "Ctrl+Alt", "Ctrl+A+B"] {
        assert_eq!(Hotkey::parse(bad), None, "{bad}");
    }
    let vk = |t: &str| Hotkey::parse(t).unwrap().virtual_key();
    assert_eq!((vk("Ctrl+D1"), vk("F12"), vk("Ctrl+NumPad3"), vk("Ctrl+a")), (Some(0x31), Some(0x7B), Some(0x63), Some(0x41)));
}

#[test]
fn every_recordable_key_parses_back() {
    let names: Vec<String> = (0..=0xFF).filter_map(key_name).collect();
    assert!(names.len() > 70);
    for vk in 0..=0xFF {
        let Some(name) = key_name(vk) else { continue };
        assert_eq!(Hotkey::parse(&format!("Ctrl+Alt+{name}")).and_then(|h| h.virtual_key()), Some(vk), "{name}");
    }
    assert_eq!((key_name(0x11), key_name(0x01)), (None, None)); // Ctrl, chuột trái
}

#[test]
fn gpu_usage_takes_busiest_engine() {
    let u = |v: &[(&str, f64)]| gpu_usage(&v.iter().map(|x| (x.0.to_string(), x.1)).collect::<Vec<_>>());
    let (total, _) = u(&[
        ("pid_100_luid_0x0_0xD1_phys_0_eng_0_engtype_3D", 20.0), ("pid_200_luid_0x0_0xD1_phys_0_eng_0_engtype_3D", 15.0),
        ("pid_100_luid_0x0_0xD1_phys_0_eng_5_engtype_VideoDecode", 30.0), ("pid_300_luid_0x0_0xAA_phys_0_eng_0_engtype_3D", 5.0),
    ]);
    assert_eq!(total, 35.0);
    assert_eq!(u(&[]).0, 0.0);
    assert_eq!(u(&[("pid_1_luid_a_eng_0_engtype_3D", 80.0), ("pid_2_luid_a_eng_0_engtype_3D", 70.0)]).0, 100.0);
    let (_, pids) = u(&[
        ("pid_100_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 40.0), ("pid_100_luid_0x0_0x1_phys_0_eng_3_engtype_VideoDecode", 10.0),
        ("pid_200_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 30.0), ("pid_200_luid_0x0_0x1_phys_0_eng_0_engtype_3D", 5.0), ("bogus", 50.0),
    ]);
    assert_eq!((pids.len(), pids[&100], pids[&200]), (2, 40.0, 35.0));
}

fn solid(color: &str) -> OverlayOptions {
    OverlayOptions { background: "solid".into(), background_color: color.into(), ..Default::default() }
}

#[test]
fn overlay_text_is_always_readable() {
    let clear = OverlayOptions::default();
    assert!(overlay_colors(&clear, true).light_text && !overlay_colors(&clear, false).light_text);
    assert_eq!(overlay_colors(&clear, true).background >> 24, 1); // vẫn bấm/kéo được
    assert_eq!(overlay_colors(&OverlayOptions { click_through: true, ..clear.clone() }, true).background >> 24, 0);
    for (c, light) in [("#FFFFFF", false), ("#FDD835", false), ("#1F1F23", true), ("#1E3A8A", true), ("#0F3D3A", true)] {
        for dark in [true, false] {
            assert_eq!(overlay_colors(&solid(c), dark).light_text, light, "{c}");
        }
    }
    for hex in OVERLAY_PRESETS {
        let bg = parse_rgb(hex).unwrap();
        let c = overlay_colors(&solid(hex), false);
        assert!(contrast(c.value & 0xFFFFFF, bg) >= 4.5, "{hex}: số liệu");
        assert!(contrast(c.label & 0xFFFFFF, bg) >= 3.0, "{hex}: nhãn");
    }
    assert!(overlay_colors(&OverlayOptions { text_color: "light".into(), ..solid("#FFFFFF") }, false).light_text);
    assert!(!overlay_colors(&OverlayOptions { text_color: "dark".into(), ..clear }, true).light_text);
    assert_eq!(overlay_colors(&solid("#1F1F23"), true).background >> 24, 0xCC);
    assert_eq!(overlay_colors(&OverlayOptions { background_opacity: 0, ..solid("#1F1F23") }, true).background >> 24, 26); // tối thiểu 10%
    assert_eq!(overlay_colors(&solid("xanh"), true).background & 0xFFFFFF, 0x1F1F23);
    assert_eq!((parse_rgb("#12345"), parse_rgb(" abcdef ")), (None, Some(0xABCDEF)));
}

const SCREEN: Rect = Rect::new(0.0, 0.0, 1920.0, 1080.0);
const SEL: Rect = Rect::new(100.0, 100.0, 400.0, 300.0);

#[test]
fn hit_test_finds_edges_and_corners() {
    use zone::*;
    for (x, y, want) in [
        (300.0, 250.0, INSIDE), (50.0, 50.0, OUTSIDE), (101.0, 250.0, LEFT), (498.0, 250.0, RIGHT), (300.0, 103.0, TOP), (300.0, 404.0, BOTTOM),
        (97.0, 97.0, LEFT | TOP), (502.0, 402.0, RIGHT | BOTTOM), (300.0, 410.0, OUTSIDE),
    ] {
        assert_eq!(SEL.hit(x, y, 6.0), want, "{x},{y}");
    }
}

#[test]
fn resize_and_shift_stay_on_screen() {
    use zone::*;
    let r = |z, x, y| SEL.resize(z, x, y, &SCREEN);
    assert_eq!(r(RIGHT, 600.0, 999.0), Rect::new(100.0, 100.0, 500.0, 300.0));
    assert_eq!(r(LEFT | BOTTOM, 50.0, 450.0), Rect::new(50.0, 100.0, 450.0, 350.0));
    assert_eq!(r(LEFT, 600.0, 0.0), Rect::new(500.0, 100.0, 100.0, 300.0)); // vượt cạnh đối diện: lật
    assert_eq!(r(LEFT | TOP, -80.0, -80.0), Rect::new(0.0, 0.0, 500.0, 400.0));
    let m = |dx, dy| SEL.shift(dx, dy, &SCREEN);
    assert_eq!(m(50.0, -20.0), Rect::new(150.0, 80.0, 400.0, 300.0));
    assert_eq!(m(5000.0, 5000.0), Rect::new(1520.0, 780.0, 400.0, 300.0));
    assert_eq!(m(-5000.0, -5000.0), Rect::new(0.0, 0.0, 400.0, 300.0));
}

#[test]
fn toolbars_go_beside_selection_then_fall_back_inside() {
    let side = |r: &Rect| place_side_bar(r, 40.0, 300.0, &SCREEN);
    let bottom = |r: &Rect| place_bottom_bar(r, 240.0, 40.0, &SCREEN);
    assert_eq!((side(&SEL), bottom(&SEL)), ((506.0, 100.0), (260.0, 406.0)));
    let edge = Rect::new(1500.0, 700.0, 420.0, 380.0);
    assert_eq!((side(&edge), bottom(&edge)), ((1454.0, 700.0), (1680.0, 654.0)));
    assert_eq!((side(&SCREEN), bottom(&SCREEN)), ((1874.0, 0.0), (1680.0, 1034.0)));
}

#[test]
fn rect_from_corners_and_intersect() {
    assert_eq!(Rect::from_corners(40.0, 60.0, 10.0, 20.0), Rect::new(10.0, 20.0, 30.0, 40.0));
    assert_eq!(SEL.intersect(&Rect::new(400.0, 300.0, 900.0, 900.0)), Rect::new(400.0, 300.0, 100.0, 100.0));
    assert!(SEL.intersect(&Rect::new(900.0, 900.0, 10.0, 10.0)).is_empty());
}
