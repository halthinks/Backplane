//! backplane-kroute: standalone headless CLI wrapping Backplane's pure-Rust EDA modules:
//!   - gerber::compare (`gerber-diff`)
//!   - gerber::rs274x (`gerber-parse`)
//!   - gerber::excellon (`excellon-parse`)
//!   - fab::drc (`drc-merge`)
//!   - kicad::kroute (`kroute-route`) — pure A* 45-degree router; full KiCad DRC sign-off still requires kicad-cli
//!   - kicad::pcb3d::{parse, mesh, glbw} (`pcb3d-glb`) — pure-Rust board mesh GLB export (no external 3D part models)
//!
//! Exit codes:
//!   0  success (match / parsed / merged / routed / exported / --help / --version)
//!   1  difference detected (gerber-diff) or no legal route found (kroute-route)
//!   3  unreadable, invalid, or empty input; parse/export/write failure
//!  64  CLI usage error (missing/unknown subcommand, bad flag or argument count)
#![allow(dead_code)]

#[path = "../copy.rs"] mod copy;
#[path = "../proc.rs"] mod proc;
#[path = "../plat/mod.rs"] #[allow(dead_code)] mod plat;
#[path = "../kicad/fl.rs"] mod fl;
#[path = "../kicad/sexpr.rs"] mod sexpr;
#[path = "../kicad/strokefont.rs"] mod strokefont;
#[path = "../kicad/strokefont_data.rs"] mod strokefont_data;
#[path = "../kicad/board.rs"] mod board;
#[path = "../kicad/schematic.rs"] mod schematic;
#[path = "../kicad/plot.rs"] mod plot;
#[path = "../kicad/plotgen.rs"] mod plotgen;
#[path = "../kicad/gerber/mod.rs"] mod gerber;
#[path = "../kicad/glb.rs"] mod glb;
#[path = "../kicad/mesh.rs"] mod mesh;
#[path = "../kicad/png.rs"] mod png;
#[path = "../kicad/solid.rs"] mod solid;
#[path = "../kicad/solidread.rs"] mod solidread;
#[path = "../kicad/stepglb.rs"] mod stepglb;
#[path = "../kicad/pcb3d/mod.rs"] mod pcb3d;

// Exact pure helpers copied from kicad/kedit.rs:126-135 to avoid pulling async IPC/embed into the headless CLI.
mod kedit {
    use serde_json::Value;
    fn nm_of(v: &Value) -> f64 {
        match v {
            Value::String(s) => s.parse().unwrap_or(0.0),
            Value::Number(n) => n.as_f64().unwrap_or(0.0),
            _ => 0.0,
        }
    }
    pub fn mm(v: &Value) -> f64 { (nm_of(v) / 1e6 * 1e6).round() / 1e6 }
    pub fn layer_name(l: &str) -> String { l.strip_prefix("BL_").unwrap_or(l).replace('_', ".") }
}
#[path = "../kicad/kroute.rs"] mod kroute;

// Exact H. Hinnant date helper from google/cal.rs:10 for fab::model::day.
mod google {
    pub mod cal {
        pub fn days(y: i64, m: i64, d: i64) -> i64 {
            let y = if m <= 2 { y - 1 } else { y };
            let era = y.div_euclid(400);
            let yoe = y - era * 400;
            let mp = (m + 9) % 12;
            let doy = (153 * mp + 2) / 5 + d - 1;
            let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
            era * 146097 + doe - 719468
        }
    }
}

#[cfg(test)]
#[path = "../kicad/project.rs"]
pub mod kicad_project;
#[cfg(test)]
mod files {
    pub mod kicad {
        pub use crate::kicad_project as project;
    }
}

#[path = "../fab"]
mod fab {
    pub mod model;
    pub mod project;
    pub mod store;
    pub mod drc;
    #[cfg(test)]
    pub mod gather {
        // Same UTC civil-from-days formula as fab/gather.rs:441.
        pub fn today() -> String {
            let d = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()) / 86400;
            let z = d as i64 + 719468;
            let era = z.div_euclid(146097);
            let doe = z - era * 146097;
            let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
            let y = yoe + era * 400;
            let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
            let mp = (5 * doy + 2) / 153;
            let dd = doy - (153 * mp + 2) / 5 + 1;
            let m = if mp < 10 { mp + 3 } else { mp - 9 };
            format!("{:04}-{:02}-{:02}", if m <= 2 { y + 1 } else { y }, m, dd)
        }
    }
}

use serde_json::{json, Value};
use std::io::Read as _;
use std::path::Path;

const USAGE: &str = "\
usage: backplane-kroute <command> [args]
       backplane-kroute --help | -h
       backplane-kroute --version | -V

commands:
  gerber-diff <GERBER_PATH> <BOARD_OR_GERBER_PATH>
      Compare a Gerber/drill file, .gbrjob, or folder against a .kicad_pcb board
      or another Gerber/drill file/folder using gerber::compare.
      Exits 0 on match, 1 on differences, 3 on unreadable/invalid/empty input.

  gerber-parse <FILE>
      Parse an RS-274X (Gerber X2/X3) file via gerber::rs274x and emit JSON.

  excellon-parse <FILE>
      Parse an Excellon drill file via gerber::excellon and emit JSON.

  drc-merge <PROFILE> <KICAD_DRU> [options]
      Merge a fab capability profile (JSON file path or bundled id: jlcpcb,
      pcbway, oshpark, eurocircuits) into a KiCad .kicad_dru file via fab::drc.
      Pass '-' as <KICAD_DRU> to read stdin, or --new if the file does not exist yet.
      options: --pro <FILE.kicad_pro> --kind <KIND> --layers <N> --copper-oz <OZ>
               --thickness-mm <MM> --finish <STR> --color <STR> --tier free|extra
               --new --write

  kroute-route <BOARD_JSON> [options]
      Route one net on a Board::from_raw JSON description using kicad::kroute's
      pure-Rust A* 45-degree router (no KiCad required).
      NOTE: Full KiCad DRC sign-off still requires kicad-cli.
      options: --net <NET> --width <MM> --no-vias --via-size <MM> --via-drill <MM>
               --planes --layers <L0,L1,...>
      Exits 0 when routed, 1 when no legal route is found, 3 on invalid input.

  pcb3d-glb <BOARD.kicad_pcb> <OUT.glb> [--name <NAME>] [--max-tris <N>]
      Export a .kicad_pcb board mesh (laminate, copper, mask, silk, hole walls)
      to binary glTF 2.0 (.glb) in pure Rust via kicad::pcb3d::{parse,mesh,glbw}.
      NOTE: External footprint 3D STEP/WRL part meshes are not loaded.

exit codes:
  0  success (match / parsed / merged / routed / exported / help / version)
  1  differences found (gerber-diff) or route not found (kroute-route)
  3  input/parse/export/write error
 64  usage error
";

const DRC_SIGNOFF_NOTE: &str =
    "kicad-cli required for full DRC sign-off (kroute checks clearances in its pure-Rust geometry model only)";
const PCB3D_NOTE: &str =
    "pure-Rust board mesh only (laminate/copper/mask/silk/hole walls); external footprint 3D STEP/WRL part meshes are not loaded";

fn read_utf8(path: &Path, what: &str) -> Result<String, (i32, String)> {
    let bytes = std::fs::read(path).map_err(|e| (3, format!("cannot read {what} `{}`: {e}", path.display())))?;
    String::from_utf8(bytes).map_err(|e| (3, format!("{what} `{}` is not valid UTF-8: {e}", path.display())))
}

fn next_arg<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, (i32, String)> {
    *i += 1;
    args.get(*i)
        .map(String::as_str)
        .ok_or_else(|| (64, format!("missing value for {flag}\n{USAGE}")))
}

fn parse_pos_f64(raw: &str, flag: &str) -> Result<f64, (i32, String)> {
    let v: f64 = raw.parse().map_err(|_| (64, format!("invalid number for {flag}: `{raw}`")))?;
    if !v.is_finite() || v <= 0.0 {
        return Err((64, format!("{flag} must be a finite positive number, got `{raw}`")));
    }
    Ok(v)
}

fn shape_json(s: &gerber::rs274x::Shape) -> Value {
    match s {
        gerber::rs274x::Shape::Stroke { ps, w } => json!({
            "type": "stroke",
            "width_mm": w,
            "points_mm": ps.iter().map(|(x, y)| json!([x, y])).collect::<Vec<_>>(),
        }),
        gerber::rs274x::Shape::Disc { c, r } => json!({
            "type": "disc",
            "center_mm": [c.0, c.1],
            "radius_mm": r,
        }),
        gerber::rs274x::Shape::Poly { ps } => json!({
            "type": "poly",
            "points_mm": ps.iter().map(|(x, y)| json!([x, y])).collect::<Vec<_>>(),
        }),
    }
}

fn cmd_gerber_parse(args: &[String]) -> Result<(i32, Value), (i32, String)> {
    if args.len() != 1 {
        return Err((64, format!("usage: backplane-kroute gerber-parse <FILE>\n")));
    }
    let path = Path::new(&args[0]);
    let text = read_utf8(path, "gerber file")?;
    let layer = gerber::rs274x::parse(&text);
    if layer.objs.is_empty() && !layer.errors.is_empty() {
        return Err((3, format!("failed to parse `{}` as RS-274X: {} (line {})", path.display(), layer.errors[0].1, layer.errors[0].0)));
    }
    if layer.objs.is_empty() && !layer.ended {
        return Err((3, format!("`{}` contains no RS-274X objects and no M02 end command", path.display())));
    }
    let layer_name = {
        let by_fn = gerber::layer_of_function(&layer.function);
        if !by_fn.is_empty() && by_fn != "Dwgs.User" {
            by_fn
        } else {
            gerber::layer_of_name(&args[0])
        }
    };
    let errors: Vec<Value> = layer.errors.iter().map(|(line, msg)| json!({"line": line, "message": msg})).collect();
    let objects: Vec<Value> = layer.objs.iter().map(|o| {
        json!({
            "line": o.line,
            "aperture": o.aperture,
            "dark": o.dark,
            "owner": {
                "net": o.owner.net,
                "part": o.owner.part,
                "pin": o.owner.pin,
                "function": o.owner.function,
            },
            "shape": shape_json(&o.shape),
        })
    }).collect();
    Ok((0, json!({
        "ok": true,
        "file": args[0],
        "function": layer.function,
        "layer": layer_name,
        "negative": layer.negative,
        "ended": layer.ended,
        "object_count": objects.len(),
        "error_count": errors.len(),
        "errors": errors,
        "objects": objects,
    })))
}

fn cmd_excellon_parse(args: &[String]) -> Result<(i32, Value), (i32, String)> {
    if args.len() != 1 {
        return Err((64, "usage: backplane-kroute excellon-parse <FILE>".into()));
    }
    let path = Path::new(&args[0]);
    let text = read_utf8(path, "excellon drill file")?;
    let drills = gerber::excellon::parse(&text);
    if drills.holes.is_empty() && !drills.errors.is_empty() {
        return Err((3, format!("failed to parse `{}` as Excellon drill file: {} (line {})", path.display(), drills.errors[0].1, drills.errors[0].0)));
    }
    if drills.holes.is_empty() && !text.contains("M48") {
        return Err((3, format!("`{}` contains no Excellon holes and no M48 header", path.display())));
    }
    let errors: Vec<Value> = drills.errors.iter().map(|(line, msg)| json!({"line": line, "message": msg})).collect();
    let holes: Vec<Value> = drills.holes.iter().map(|(h, line)| match h {
        gerber::excellon::Hole::Drill { c, d } => json!({
            "kind": "drill",
            "line": line,
            "center_mm": [c.0, c.1],
            "diameter_mm": d,
        }),
        gerber::excellon::Hole::Slot { a, b, d } => json!({
            "kind": "slot",
            "line": line,
            "start_mm": [a.0, a.1],
            "end_mm": [b.0, b.1],
            "diameter_mm": d,
        }),
    }).collect();
    Ok((0, json!({
        "ok": true,
        "file": args[0],
        "plated": drills.plated,
        "hole_count": holes.len(),
        "error_count": errors.len(),
        "errors": errors,
        "holes": holes,
    })))
}

fn read_gerber_set_checked(path: &Path, label: &str) -> Result<gerber::Read, (i32, String)> {
    if !path.exists() {
        return Err((3, format!("{label} `{}` does not exist", path.display())));
    }
    if gerber::set_files(path).is_empty() {
        return Err((3, format!("no Gerber or drill files found at {label} `{}`", path.display())));
    }
    let r = gerber::read_set(path);
    if r.items.is_empty() {
        let detail = if r.notes.is_empty() { "no drawable items".to_string() } else { r.notes.join("; ") };
        return Err((3, format!("{label} `{}` produced no Gerber/drill items: {detail}", path.display())));
    }
    Ok(r)
}

fn cmd_gerber_diff(args: &[String]) -> Result<(i32, Value), (i32, String)> {
    if args.len() != 2 {
        return Err((64, "usage: backplane-kroute gerber-diff <GERBER_PATH> <BOARD_OR_GERBER_PATH>".into()));
    }
    let path_a = Path::new(&args[0]);
    let path_b = Path::new(&args[1]);
    let a = read_gerber_set_checked(path_a, "gerber input A")?;
    let mut notes = a.notes;
    let is_pcb_b = path_b.extension().and_then(|e| e.to_str()).map_or(false, |e| e.eq_ignore_ascii_case("kicad_pcb"));
    let (mode, b_items) = if is_pcb_b {
        let bytes = std::fs::read(path_b).map_err(|e| (3, format!("cannot read board `{}`: {e}", path_b.display())))?;
        let forms = sexpr::forms(&bytes).ok_or_else(|| (3, format!("invalid or truncated KiCad board `{}`", path_b.display())))?;
        ("gerber_vs_board", plotgen::board_items(&forms))
    } else {
        let b = read_gerber_set_checked(path_b, "gerber/board input B")?;
        notes.extend(b.notes);
        ("gerber_vs_gerber", b.items)
    };
    let (_marks, layers) = gerber::compare::compare(&a.items, &b_items);
    if layers.is_empty() {
        return Err((3, "no comparable layers (gerber::compare covers F.Cu, In1..In6.Cu, B.Cu, Drills, Edge.Cuts)".into()));
    }
    let total_differences: usize = layers.iter().map(|l| l.places.len()).sum();
    let differing_layers = layers.iter().filter(|l| l.removed + l.added > 0).count();
    let layer_json: Vec<Value> = layers.iter().map(|l| {
        let places: Vec<Value> = l.places.iter().map(|p| json!({
            "side": p.side(),
            "board_only": p.board && !p.gerbers,
            "gerbers_only": !p.board && p.gerbers,
            "changed": p.board && p.gerbers,
            "bbox_mm": p.b,
            "at_mm": gerber::compare::at_text(p.b),
            "what": p.what,
        })).collect();
        json!({
            "name": l.name,
            "removed": l.removed,
            "added": l.added,
            "difference_count": l.places.len(),
            "places": places,
        })
    }).collect();
    let matched = total_differences == 0;
    let code = if matched { 0 } else { 1 };
    Ok((code, json!({
        "ok": true,
        "match": matched,
        "mode": mode,
        "input_a": args[0],
        "input_b": args[1],
        "compared_layers": layers.len(),
        "differing_layers": differing_layers,
        "total_differences": total_differences,
        "layers": layer_json,
        "notes": notes,
    })))
}

fn cmd_drc_merge(args: &[String]) -> Result<(i32, Value), (i32, String)> {
    let mut pos: Vec<String> = Vec::new();
    let mut pro_path: Option<String> = None;
    let mut kind = "pcb".to_string();
    let mut opts = json!({});
    let mut tier = "free".to_string();
    let mut allow_new = false;
    let mut do_write = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pro" => pro_path = Some(next_arg(args, &mut i, "--pro")?.to_string()),
            "--kind" => kind = next_arg(args, &mut i, "--kind")?.to_string(),
            "--layers" => opts["layers"] = json!(parse_pos_f64(next_arg(args, &mut i, "--layers")?, "--layers")?),
            "--copper-oz" => opts["copper_oz"] = json!(parse_pos_f64(next_arg(args, &mut i, "--copper-oz")?, "--copper-oz")?),
            "--thickness-mm" => opts["thickness_mm"] = json!(parse_pos_f64(next_arg(args, &mut i, "--thickness-mm")?, "--thickness-mm")?),
            "--finish" => opts["finish"] = json!(next_arg(args, &mut i, "--finish")?),
            "--color" => opts["color"] = json!(next_arg(args, &mut i, "--color")?),
            "--tier" => tier = next_arg(args, &mut i, "--tier")?.to_string(),
            "--new" => allow_new = true,
            "--write" => do_write = true,
            f if f.starts_with("--") => return Err((64, format!("unknown option `{f}` for drc-merge"))),
            _ => pos.push(args[i].clone()),
        }
        i += 1;
    }
    if pos.len() != 2 {
        return Err((64, "usage: backplane-kroute drc-merge <PROFILE> <KICAD_DRU> [--pro FILE] [--kind KIND] [--layers N] [--copper-oz OZ] [--thickness-mm MM] [--finish STR] [--color STR] [--tier free|extra] [--new] [--write]".into()));
    }
    if !fab::model::KINDS.contains(&kind.as_str()) {
        return Err((64, format!("invalid --kind `{kind}` (expected one of: {})", fab::model::KINDS.join(", "))));
    }
    if tier != "free" && tier != "extra" {
        return Err((64, format!("invalid --tier `{tier}` (expected `free` or `extra`)")));
    }

    let profile_arg = &pos[0];
    let profile_path = Path::new(profile_arg);
    let profile = if profile_path.exists() {
        let text = read_utf8(profile_path, "fab profile")?;
        fab::model::Profile::parse(&text).map_err(|e| (3, e))?
    } else if let Some(b) = fab::store::baseline(profile_arg) {
        b
    } else {
        return Err((3, format!("fab profile `{profile_arg}` is neither an existing file nor a bundled id (jlcpcb, pcbway, oshpark, eurocircuits)")));
    };

    let dru_arg = &pos[1];
    if do_write && dru_arg == "-" {
        return Err((64, "cannot combine --write with '-' stdin for <KICAD_DRU>".into()));
    }
    let dru_text = if dru_arg == "-" {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf).map_err(|e| (3, format!("cannot read stdin: {e}")))?;
        buf
    } else {
        let p = Path::new(dru_arg);
        if p.exists() {
            read_utf8(p, "kicad_dru file")?
        } else if allow_new {
            String::new()
        } else {
            return Err((3, format!("kicad_dru file `{}` does not exist (pass '-' for stdin or --new to initialize)", p.display())));
        }
    };

    let project_rules = match pro_path {
        Some(ref p) => {
            let text = read_utf8(Path::new(p), "kicad_pro file")?;
            let _: Value = serde_json::from_str(&text).map_err(|e| (3, format!("invalid JSON in kicad_pro `{p}`: {e}")))?;
            fab::drc::project_rules(&text)
        }
        None => fab::drc::ProjectRules::default(),
    };

    let choice = fab::project::Choice {
        fab: profile.fab.clone(),
        kind: kind.clone(),
        options: opts,
        by: "cli".into(),
        rev_seen: 0,
        from: profile_arg.clone(),
        tier: tier.clone(),
    };
    let plan = fab::drc::plan(&profile, &choice, &project_rules, &dru_text);
    let merged = fab::drc::merge(&dru_text, &plan.section);
    let status = fab::drc::status(&dru_text, &plan);
    if do_write {
        fab::drc::write(Path::new(dru_arg), &plan).map_err(|e| (3, format!("failed to write `{dru_arg}`: {e}")))?;
    }
    let rules: Vec<Value> = plan.rules.iter().map(|r| json!({
        "name": r.name,
        "condition": r.cond,
        "constraint": r.constraint,
        "min_mm": r.min,
        "comment": r.comment,
    })).collect();

    Ok((0, json!({
        "ok": true,
        "fab": profile.fab,
        "rev": profile.rev,
        "updated": profile.updated,
        "kind": kind,
        "tier": tier,
        "options": choice.opts().json(),
        "status": status,
        "rule_count": rules.len(),
        "rules": rules,
        "suggestions": plan.suggestions,
        "conflicts": plan.conflicts,
        "costs_more": plan.costs_more,
        "section": plan.section,
        "merged": merged,
        "written": do_write,
    })))
}

fn parse_layer_spec(spec: &str, board: &kroute::Board) -> Result<Vec<usize>, (i32, String)> {
    let mut out = Vec::new();
    for tok in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(idx) = tok.parse::<usize>() {
            if idx >= board.layers.len() {
                return Err((3, format!("layer index {idx} out of range (board has {} copper layers: {:?})", board.layers.len(), board.layers)));
            }
            out.push(idx);
        } else if let Some(idx) = board.layer(tok) {
            out.push(idx);
        } else {
            return Err((3, format!("unknown copper layer `{tok}` (board layers: {:?})", board.layers)));
        }
    }
    Ok(out)
}

fn cmd_kroute_route(args: &[String]) -> Result<(i32, Value), (i32, String)> {
    let mut pos: Vec<String> = Vec::new();
    let mut net_flag: Option<String> = None;
    let mut width_flag: Option<f64> = None;
    let mut no_vias = false;
    let mut via_size: Option<f64> = None;
    let mut via_drill: Option<f64> = None;
    let mut planes_flag = false;
    let mut layers_flag: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--net" => net_flag = Some(next_arg(args, &mut i, "--net")?.to_string()),
            "--width" => width_flag = Some(parse_pos_f64(next_arg(args, &mut i, "--width")?, "--width")?),
            "--no-vias" => no_vias = true,
            "--via-size" => via_size = Some(parse_pos_f64(next_arg(args, &mut i, "--via-size")?, "--via-size")?),
            "--via-drill" => via_drill = Some(parse_pos_f64(next_arg(args, &mut i, "--via-drill")?, "--via-drill")?),
            "--planes" => planes_flag = true,
            "--layers" => layers_flag = Some(next_arg(args, &mut i, "--layers")?.to_string()),
            f if f.starts_with("--") => return Err((64, format!("unknown option `{f}` for kroute-route"))),
            _ => pos.push(args[i].clone()),
        }
        i += 1;
    }
    if pos.len() != 1 {
        return Err((64, "usage: backplane-kroute kroute-route <BOARD_JSON> [--net NET] [--width MM] [--no-vias] [--via-size MM] [--via-drill MM] [--planes] [--layers L0,L1,...]".into()));
    }
    if via_size.is_some() != via_drill.is_some() {
        return Err((64, "--via-size and --via-drill must be passed together".into()));
    }

    let text = read_utf8(Path::new(&pos[0]), "board JSON")?;
    let v: Value = serde_json::from_str(&text).map_err(|e| (3, format!("invalid JSON in `{}`: {e}", pos[0])))?;
    let obj = v.as_object().ok_or_else(|| (3, "board JSON root must be an object".into()))?;
    let enabled: Vec<String> = obj
        .get("enabled_layers")
        .and_then(Value::as_array)
        .ok_or_else(|| (3, "board JSON missing `enabled_layers` array (e.g. [\"BL_F_Cu\",\"BL_B_Cu\"])".into()))?
        .iter()
        .filter_map(|x| x.as_str().map(str::to_string))
        .collect();
    let arr = |k: &str| -> Vec<Value> { obj.get(k).and_then(Value::as_array).cloned().unwrap_or_default() };
    let rules = obj.get("rules").unwrap_or(&Value::Null);
    let classes = obj.get("classes").unwrap_or(&Value::Null);
    let mut board = kroute::Board::from_raw(
        &enabled,
        &arr("footprints"),
        &arr("tracks"),
        &arr("arcs"),
        &arr("vias"),
        &arr("zones"),
        &arr("shapes"),
        rules,
        classes,
    );
    if board.layers.is_empty() {
        return Err((3, "board JSON has no copper (.Cu) layers in `enabled_layers`".into()));
    }

    let net = net_flag
        .or_else(|| obj.get("net").and_then(Value::as_str).map(str::to_string))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| (64, "missing net name: pass --net <NET> or set `\"net\"` in board JSON".into()))?;

    let width = match width_flag.or_else(|| obj.get("width_mm").and_then(Value::as_f64)) {
        Some(w) if w.is_finite() && w > 0.0 => w,
        Some(w) => return Err((3, format!("invalid width_mm `{w}`: must be finite and > 0"))),
        None => 0.2,
    };
    let vias = if no_vias {
        false
    } else {
        obj.get("vias_enabled").and_then(Value::as_bool).unwrap_or(true)
    };
    let via = match (via_size, via_drill) {
        (Some(s), Some(d)) => Some((s, d)),
        _ => obj.get("via").and_then(Value::as_array).and_then(|a| {
            let s = a.first()?.as_f64()?;
            let d = a.get(1)?.as_f64()?;
            (s.is_finite() && s > 0.0 && d.is_finite() && d > 0.0).then_some((s, d))
        }),
    };
    let planes = planes_flag || obj.get("planes").and_then(Value::as_bool).unwrap_or(false);
    let layers = match layers_flag {
        Some(ref spec) => parse_layer_spec(spec, &board)?,
        None => {
            let mut ls = Vec::new();
            if let Some(a) = obj.get("route_layers").and_then(Value::as_array) {
                for item in a {
                    if let Some(idx) = item.as_u64() {
                        let idx = idx as usize;
                        if idx >= board.layers.len() {
                            return Err((3, format!("route_layers index {idx} out of range (board has {} layers)", board.layers.len())));
                        }
                        ls.push(idx);
                    } else if let Some(name) = item.as_str() {
                        let idx = board.layer(name).ok_or_else(|| (3, format!("unknown layer `{name}` in route_layers (board layers: {:?})", board.layers)))?;
                        ls.push(idx);
                    } else {
                        return Err((3, "route_layers entries must be layer indices or names".into()));
                    }
                }
            }
            ls
        }
    };

    let opts = kroute::Opts { width, layers, vias, via, planes };
    let layer_names = board.layers.clone();
    let format_routed = |r: &kroute::Routed| -> (Vec<Value>, Vec<Value>) {
        let tracks = r.tracks.iter().map(|(a, b, l)| json!({
            "start_mm": [a.0, a.1],
            "end_mm": [b.0, b.1],
            "layer_index": l,
            "layer": layer_names.get(*l).map(String::as_str).unwrap_or(""),
        })).collect();
        let vias = r.vias.iter().map(|(p, sp)| json!({
            "at_mm": [p.0, p.1],
            "from": sp.from,
            "to": sp.to,
            "from_layer": layer_names.get(sp.from).map(String::as_str).unwrap_or(""),
            "to_layer": layer_names.get(sp.to).map(String::as_str).unwrap_or(""),
            "type": sp.ty,
            "size_mm": sp.size,
            "drill_mm": sp.drill,
        })).collect();
        (tracks, vias)
    };

    match kroute::route_net(&mut board, &net, &opts) {
        Ok(routed) => {
            let (tracks, vias_out) = format_routed(&routed);
            Ok((0, json!({
                "ok": true,
                "net": net,
                "width_mm": width,
                "vias_enabled": vias,
                "layers": layer_names,
                "length_mm": routed.length,
                "track_count": tracks.len(),
                "via_count": vias_out.len(),
                "tracks": tracks,
                "vias": vias_out,
                "drc_signoff": DRC_SIGNOFF_NOTE,
            })))
        }
        Err((partial, msg)) => {
            let (tracks, vias_out) = format_routed(&partial);
            Ok((1, json!({
                "ok": false,
                "net": net,
                "width_mm": width,
                "vias_enabled": vias,
                "layers": layer_names,
                "error": msg,
                "partial": {
                    "length_mm": partial.length,
                    "track_count": tracks.len(),
                    "via_count": vias_out.len(),
                    "tracks": tracks,
                    "vias": vias_out,
                },
                "drc_signoff": DRC_SIGNOFF_NOTE,
            })))
        }
    }
}

fn cmd_pcb3d_glb(args: &[String]) -> Result<(i32, Value), (i32, String)> {
    let mut pos: Vec<String> = Vec::new();
    let mut name_flag: Option<String> = None;
    let mut max_tris: usize = pcb3d::mesh::MOST_TRIS;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--name" => name_flag = Some(next_arg(args, &mut i, "--name")?.to_string()),
            "--max-tris" => {
                let raw = next_arg(args, &mut i, "--max-tris")?;
                max_tris = raw.parse().map_err(|_| (64, format!("invalid --max-tris `{raw}`")))?;
                if max_tris == 0 {
                    return Err((64, "--max-tris must be > 0".into()));
                }
            }
            f if f.starts_with("--") => return Err((64, format!("unknown option `{f}` for pcb3d-glb"))),
            _ => pos.push(args[i].clone()),
        }
        i += 1;
    }
    if pos.len() != 2 {
        return Err((64, "usage: backplane-kroute pcb3d-glb <BOARD.kicad_pcb> <OUT.glb> [--name NAME] [--max-tris N]".into()));
    }
    let in_path = Path::new(&pos[0]);
    let out_path = Path::new(&pos[1]);
    let bytes = std::fs::read(in_path).map_err(|e| (3, format!("cannot read board `{}`: {e}", in_path.display())))?;
    let board = pcb3d::parse::board(&bytes).map_err(|e| (3, format!("cannot parse `{}`: {e}", in_path.display())))?;
    let layers = pcb3d::mesh::layers_within(&board, max_tris);
    let total_tris: usize = layers.iter().map(|l| l.tris()).sum();
    if total_tris == 0 {
        return Err((3, format!("`{}` produced 0 triangles (missing outline/copper?)", in_path.display())));
    }
    let name = name_flag.unwrap_or_else(|| {
        in_path.file_stem().and_then(|s| s.to_str()).unwrap_or("board").to_string()
    });
    let glb_bytes = pcb3d::glbw::glb(&layers, &name);
    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| (3, format!("cannot create output directory `{}`: {e}", parent.display())))?;
    }
    std::fs::write(out_path, &glb_bytes).map_err(|e| (3, format!("cannot write `{}`: {e}", out_path.display())))?;
    let layer_info: Vec<Value> = layers.iter().filter(|l| !l.idx.is_empty()).map(|l| json!({
        "name": l.name,
        "triangles": l.tris(),
    })).collect();
    Ok((0, json!({
        "ok": true,
        "input": pos[0],
        "output": pos[1],
        "name": name,
        "bytes": glb_bytes.len(),
        "layer_count": layer_info.len(),
        "triangle_count": total_tris,
        "layers": layer_info,
        "note": PCB3D_NOTE,
    })))
}

enum Action {
    Help,
    Version,
    Run(Result<(i32, Value), (i32, String)>),
}

fn dispatch(args: &[String]) -> Action {
    let Some(cmd) = args.first().map(String::as_str) else {
        return Action::Run(Err((64, USAGE.to_string())));
    };
    let rest = &args[1..];
    match cmd {
        "--help" | "-h" | "help" => Action::Help,
        "--version" | "-V" => Action::Version,
        "gerber-diff" => Action::Run(cmd_gerber_diff(rest)),
        "gerber-parse" => Action::Run(cmd_gerber_parse(rest)),
        "excellon-parse" => Action::Run(cmd_excellon_parse(rest)),
        "drc-merge" => Action::Run(cmd_drc_merge(rest)),
        "kroute-route" => Action::Run(cmd_kroute_route(rest)),
        "pcb3d-glb" => Action::Run(cmd_pcb3d_glb(rest)),
        other => Action::Run(Err((64, format!("unknown command `{other}`\n{USAGE}")))),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match dispatch(&args) {
        Action::Help => {
            print!("{USAGE}");
            std::process::exit(0);
        }
        Action::Version => {
            println!("backplane-kroute {}", env!("CARGO_PKG_VERSION"));
            std::process::exit(0);
        }
        Action::Run(Ok((code, val))) => {
            println!("{}", serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string()));
            std::process::exit(code);
        }
        Action::Run(Err((code, msg))) => {
            if msg.ends_with('\n') {
                eprint!("{msg}");
            } else {
                eprintln!("{msg}");
            }
            std::process::exit(code);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(xs: &[&str]) -> Vec<String> { xs.iter().map(|x| (*x).to_string()).collect() }

    #[test]
    fn cli_help_version_and_usage_errors() {
        assert!(matches!(dispatch(&s(&["--help"])), Action::Help));
        assert!(matches!(dispatch(&s(&["-h"])), Action::Help));
        assert!(matches!(dispatch(&s(&["--version"])), Action::Version));
        assert!(matches!(dispatch(&s(&[])), Action::Run(Err((64, _)))));
        assert!(matches!(dispatch(&s(&["nonexistent"])), Action::Run(Err((64, _)))));
        assert!(matches!(dispatch(&s(&["gerber-parse"])), Action::Run(Err((64, _)))));
        assert!(matches!(dispatch(&s(&["gerber-diff", "only-one"])), Action::Run(Err((64, _)))));
        assert!(matches!(dispatch(&s(&["drc-merge", "jlcpcb"])), Action::Run(Err((64, _)))));
        assert!(matches!(dispatch(&s(&["kroute-route", "b.json", "--via-size", "0.5"])), Action::Run(Err((64, _)))));
    }

    #[test]
    fn gerber_and_excellon_parse_real_and_reject_garbage() {
        let d = crate::plat::tmp::dir("bk-parse");
        let gbr = d.join("b-F_Cu.gbr");
        std::fs::write(&gbr, "%TF.FileFunction,Copper,L1,Top*%\n%FSLAX46Y46*%\n%MOMM*%\n%ADD10C,0.25*%\n%TO.N,GND*%\nD10*\nX0Y0D02*\nX1000000Y-2000000D01*\nM02*\n").unwrap();
        let (code, val) = cmd_gerber_parse(&s(&[gbr.to_str().unwrap()])).unwrap();
        assert_eq!(code, 0);
        assert_eq!(val["layer"], "F.Cu");
        assert_eq!(val["object_count"], 1);
        assert_eq!(val["ended"], true);

        let drl = d.join("b-PTH.drl");
        std::fs::write(&drl, "M48\n; #@! TF.FileFunction,Plated,1,2,PTH\nMETRIC\nT1C0.300\n%\nT1\nX1.0Y-2.0\nM30\n").unwrap();
        let (code, val) = cmd_excellon_parse(&s(&[drl.to_str().unwrap()])).unwrap();
        assert_eq!(code, 0);
        assert_eq!(val["plated"], true);
        assert_eq!(val["hole_count"], 1);

        let bad = d.join("bad.txt");
        std::fs::write(&bad, "not a gerber or drill file\n").unwrap();
        assert_eq!(cmd_gerber_parse(&s(&[bad.to_str().unwrap()])).unwrap_err().0, 3);
        assert_eq!(cmd_excellon_parse(&s(&[bad.to_str().unwrap()])).unwrap_err().0, 3);
    }

    #[test]
    fn gerber_diff_detects_match_diff_and_uncomparable() {
        let d = crate::plat::tmp::dir("bk-diff");
        let a = d.join("a-F_Cu.gbr");
        let b_same = d.join("b-same-F_Cu.gbr");
        let b_moved = d.join("b-moved-F_Cu.gbr");
        let silk = d.join("c-F_SilkS.gbr");
        let base = "%TF.FileFunction,Copper,L1,Top*%\n%FSLAX46Y46*%\n%MOMM*%\n%ADD10C,0.25*%\nD10*\nX0Y0D02*\nX5000000Y0D01*\nM02*\n";
        let moved = "%TF.FileFunction,Copper,L1,Top*%\n%FSLAX46Y46*%\n%MOMM*%\n%ADD10C,0.25*%\nD10*\nX0Y1000000D02*\nX5000000Y1000000D01*\nM02*\n";
        let silk_txt = "%TF.FileFunction,Legend,Top*%\n%FSLAX46Y46*%\n%MOMM*%\n%ADD10C,0.15*%\nD10*\nX0Y0D02*\nX5000000Y0D01*\nM02*\n";
        std::fs::write(&a, base).unwrap();
        std::fs::write(&b_same, base).unwrap();
        std::fs::write(&b_moved, moved).unwrap();
        std::fs::write(&silk, silk_txt).unwrap();

        let (c0, v0) = cmd_gerber_diff(&s(&[a.to_str().unwrap(), b_same.to_str().unwrap()])).unwrap();
        assert_eq!(c0, 0);
        assert_eq!(v0["match"], true);
        assert_eq!(v0["compared_layers"], 1);

        let (c1, v1) = cmd_gerber_diff(&s(&[a.to_str().unwrap(), b_moved.to_str().unwrap()])).unwrap();
        assert_eq!(c1, 1);
        assert_eq!(v1["match"], false);
        assert!(v1["total_differences"].as_u64().unwrap() >= 1);

        assert_eq!(cmd_gerber_diff(&s(&[silk.to_str().unwrap(), silk.to_str().unwrap()])).unwrap_err().0, 3);
    }

    #[test]
    fn drc_merge_uses_bundled_profile_and_preserves_hand_rules() {
        let d = crate::plat::tmp::dir("bk-drc");
        let dru = d.join("board.kicad_dru");
        let pro = d.join("board.kicad_pro");
        let hand = "(version 1)\n(rule \"hand\" (constraint clearance (min 0.05mm)))\n";
        std::fs::write(&dru, hand).unwrap();
        std::fs::write(&pro, r#"{"board":{"design_settings":{"rules":{"min_track_width":0.2}}},"net_settings":{"classes":[{"name":"Default","clearance":0.2},{"name":"Fine","clearance":0.075}]}}"#).unwrap();
        let (code, val) = cmd_drc_merge(&s(&["jlcpcb", dru.to_str().unwrap(), "--pro", pro.to_str().unwrap(), "--layers", "4"])).unwrap();
        assert_eq!(code, 0);
        assert_eq!(val["fab"], "jlcpcb");
        assert!(val["rule_count"].as_u64().unwrap() > 0);
        assert!(val["merged"].as_str().unwrap().contains("(rule \"hand\""));
        assert!(!val["conflicts"].as_array().unwrap().is_empty());
        assert_eq!(cmd_drc_merge(&s(&["jlcpcb", d.join("missing.kicad_dru").to_str().unwrap()])).unwrap_err().0, 3);
        assert_eq!(cmd_drc_merge(&s(&["no_such_fab", dru.to_str().unwrap()])).unwrap_err().0, 3);
    }

    #[test]
    fn kroute_route_routes_around_obstacle_and_reports_unroutable() {
        let d = crate::plat::tmp::dir("bk-kroute");
        let board_json = d.join("board.json");
        let payload = json!({
            "enabled_layers": ["BL_F_Cu", "BL_B_Cu"],
            "rules": {"min_clearance": {"value_nm": "150000"}},
            "footprints": [
                {
                    "reference_field": {"text": {"text": {"text": "R1"}}},
                    "definition": {"items": [{
                        "@type": "kiapi.board.types.Pad",
                        "number": "1",
                        "type": "PT_SMD",
                        "net": {"name": "A"},
                        "position": {"x_nm": "0", "y_nm": "0"},
                        "pad_stack": {"layers": ["BL_F_Cu"], "copper_layers": [{"shape": "PSS_RECT", "size": {"x_nm": "400000", "y_nm": "400000"}}]}
                    }]}
                },
                {
                    "reference_field": {"text": {"text": {"text": "R2"}}},
                    "definition": {"items": [{
                        "@type": "kiapi.board.types.Pad",
                        "number": "1",
                        "type": "PT_SMD",
                        "net": {"name": "A"},
                        "position": {"x_nm": "4000000", "y_nm": "0"},
                        "pad_stack": {"layers": ["BL_F_Cu"], "copper_layers": [{"shape": "PSS_RECT", "size": {"x_nm": "400000", "y_nm": "400000"}}]}
                    }]}
                }
            ],
            "tracks": [{
                "layer": "BL_F_Cu",
                "net": {"name": "B"},
                "start": {"x_nm": "2000000", "y_nm": "-30000000"},
                "end": {"x_nm": "2000000", "y_nm": "30000000"},
                "width": {"value_nm": "200000"}
            }]
        });
        std::fs::write(&board_json, serde_json::to_string(&payload).unwrap()).unwrap();

        let (c_ok, v_ok) = cmd_kroute_route(&s(&[board_json.to_str().unwrap(), "--net", "A", "--width", "0.2"])).unwrap();
        assert_eq!(c_ok, 0, "{v_ok}");
        assert_eq!(v_ok["ok"], true);
        assert_eq!(v_ok["via_count"], 2);
        assert!(v_ok["track_count"].as_u64().unwrap() >= 3);

        let (c_fail, v_fail) = cmd_kroute_route(&s(&[board_json.to_str().unwrap(), "--net", "A", "--width", "0.2", "--no-vias"])).unwrap();
        assert_eq!(c_fail, 1, "{v_fail}");
        assert_eq!(v_fail["ok"], false);
        assert!(v_fail["error"].as_str().unwrap().contains("without vias"));
    }

    #[test]
    fn pcb3d_glb_exports_valid_gltf2_binary() {
        let d = crate::plat::tmp::dir("bk-pcb3d");
        let pcb = d.join("mini.kicad_pcb");
        let glb = d.join("mini.glb");
        let text = "\
(kicad_pcb (version 20240108) (generator pcbnew)
  (general (thickness 1.6))
  (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal) (44 \"Edge.Cuts\" user))
  (gr_rect (start 0 0) (end 10 10) (stroke (width 0.1)) (layer \"Edge.Cuts\"))
  (segment (start 2 2) (end 8 8) (width 0.5) (layer \"F.Cu\") (net 0))
)";
        std::fs::write(&pcb, text).unwrap();
        let (code, val) = cmd_pcb3d_glb(&s(&[pcb.to_str().unwrap(), glb.to_str().unwrap()])).unwrap();
        assert_eq!(code, 0);
        assert!(val["triangle_count"].as_u64().unwrap() > 0);
        let bytes = std::fs::read(&glb).unwrap();
        assert_eq!(&bytes[0..4], b"glTF");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 2);

        let bad = d.join("bad.kicad_pcb");
        std::fs::write(&bad, "not a kicad pcb").unwrap();
        assert_eq!(cmd_pcb3d_glb(&s(&[bad.to_str().unwrap(), glb.to_str().unwrap()])).unwrap_err().0, 3);
    }
}
