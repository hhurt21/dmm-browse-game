use crate::*;
use std::time::Instant;
fn t(name: &str, n: usize, mut f: impl FnMut()) {
    let mut v: Vec<f64> = (0..n).map(|_| { let a = Instant::now(); f(); a.elapsed().as_secs_f64() * 1000.0 }).collect();
    let first = v[0];
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!("BENCH {name} first {first:.3} median {:.3} max {:.3} ms", v[n / 2], v[n - 1]);
}
#[test]
fn tmp_bench() {
    let tmp = crate::test_util::TestTempDir::new("tmpbench");
    let d: &std::path::Path = &tmp;
    let icons = d.join("icons");
    std::fs::create_dir_all(&icons).unwrap();
    for n in [20usize, 60] {
        let games: Vec<config::GameEntry> = (0..n).map(|i| config::GameEntry::new_basic(format!("game{i}"), format!("ゲーム{i}"), config::HOST_DMM.into(), 960, 640, 0)).collect();
        for g in &games { std::fs::write(icons.join(format!("{}.jpg", g.safe_icon_stem())), vec![1u8; 8000]).unwrap(); }
        t(&format!("games_json_{n}"), 60, || {
            /*ICONS*/
            let v: Vec<serde_json::Value> = games.iter().map(|g| g.to_launcher_json(/*IC*/, "fhd")).collect();
            let j = std::hint::black_box(&v);
            /*STAT*/
        });
    }
    t("catalog_builtin", 60, || { std::hint::black_box(config::catalog_json(d)); });
    let ex: Vec<serde_json::Value> = (0..60).map(|i| serde_json::json!({ "id": format!("ext{i}"), "name": format!("追加{i}"), "host": config::HOST_DMM, "width": 960, "height": 640 })).collect();
    std::fs::write(d.join("catalog.json"), serde_json::json!({ "games": ex }).to_string()).unwrap();
    t("catalog_with_file", 60, || { std::hint::black_box(config::catalog_json(d)); });
    std::fs::write(d.join("last_session.json"), r#"{"name":"x","view":"multi","mv_layout":"auto","main_games":["a:b","a:c","a:d"],"detached":[],"volumes":{}}"#).unwrap();
    t("last_session", 60, || { std::hint::black_box(features::workspace::last_session_count(d)); });
    for (n, total) in [(500usize, 500usize), (2500, 3000)] {
        for i in 0..n {
            let p = d.join("shots").join(format!("game{}", i % 6)).join(format!("2026-{:02}", i % 12 + 1));
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(p.join(format!("s{total}_{i}.png")), vec![1u8; 2000]).unwrap();
        }
        t(&format!("media_total_{total}"), 30, || { std::hint::black_box(features::storage_rot::/*MEDIA*/(d, &d.join("recordings"))); });
    }
    t("gpu_detect", 5, || { std::hint::black_box(upscale::detect_primary_gpu()); });
    t("shader_list", 30, || { std::hint::black_box(shader_chain::list_files(&d.join("shaders"))); });
}
