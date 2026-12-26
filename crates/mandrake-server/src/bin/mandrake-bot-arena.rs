use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use mandrake_common::FourCC;
use mandrake_net::game_kind::GameKind;
use mandrake_server::bot::arena::{
    ArenaEnvironment, BenchConfig, RefinePolicyConfig, TrainConfig, default_arena_maps,
    default_arena_modes, game_slug, params_const_name_for_game, parse_arena_game_kind,
    parse_arena_game_types, parse_arena_plugins, policy_const_name_for_game,
    run_mirrored_policy_benchmark_with_films, run_nes_training, run_policy_refinement,
};
use mandrake_server::bot::imitation::{
    ImitationTrainConfig, extract_imitation_dataset, train_imitation_policy,
};
use mandrake_server::bot::params::{BotDifficulty, BotParams};
use mandrake_server::bot::policy::{FormationChoice, MacroAction, TacticalPolicyNet};
use mandrake_server::bot::trace::{TraceFilmConfig, format_trace_report, trace_film};
use mandrake_server::config::{Config, ResolvedConfig};

fn main() -> anyhow::Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help") {
        print_usage();
        return Ok(());
    }

    let subcmd = args.remove(0);
    match subcmd.as_str() {
        "bench" => cmd_bench(&args),
        "train" => cmd_train(&args),
        "imitate" => cmd_imitate(&args),
        "refine-policy" => cmd_refine_policy(&args),
        "trace-film" => cmd_trace_film(&args),
        other => bail!(
            "unknown subcommand {other:?} (expected 'bench', 'train', 'imitate', 'refine-policy', or 'trace-film')"
        ),
    }
}

fn print_usage() {
    println!(
        "Usage:\n\
         \x20 mandrake-bot-arena bench [options]\n\
         \x20   --game <myth2|tfl|myth3>   Game engine (default: myth2)\n\
         \x20   --data-dir <PATH>          Game folder (defaults to MYTH2/TFL/MYTH3_DATA_DIR / auto-detect)\n\
         \x20   --myth3-dir <PATH>         Optional Myth III folder for M3-in-M2 maps (myth2 only)\n\
         \x20   --maps <LIST>              Comma-separated 4CC mesh IDs (default: 85gi,10ph,50gu / 58cm / 20ca)\n\
         \x20   --plugins <LIST>           Optional comma-separated plugin names to layer on top of base tags\n\
         \x20   --game-types <LIST>        Comma-separated game types 0..=12 (aliases: --game-type, --modes; default: 0,2,9)\n\
         \x20   --pairs <N>                Mirrored-seed pairs (default: 30 -> 60 matches)\n\
         \x20   --max-ticks <T>            Match time limit in ticks (default: 5400)\n\
         \x20   --seed <U32>               Base seed (default: 20261221)\n\
         \x20   --threads <N>              Worker threads (0 = available_parallelism)\n\
         \x20   --candidate <TIER|TOML>    easy | normal | hard | path/to/params.toml (default: hard)\n\
         \x20   --baseline <TIER|TOML>     easy | normal | hard | path/to/params.toml (default: normal)\n\
         \x20   --candidate-policy <SPEC>  baked | off | path/to/policy.toml (default: baked)\n\
         \x20   --baseline-policy <SPEC>   baked | off | path/to/policy.toml (default: baked)\n\
         \x20   --films-dir <PATH>         Optional directory to write recorded .m2rec/.tflrec/.m3rec films\n\n\
         \x20 mandrake-bot-arena train [options]\n\
         \x20   --game <myth2|tfl|myth3>   Game engine (default: myth2)\n\
         \x20   --data-dir <PATH>          Game folder (defaults to MYTH2/TFL/MYTH3_DATA_DIR / auto-detect)\n\
         \x20   --myth3-dir <PATH>         Optional Myth III folder (myth2 only)\n\
         \x20   --maps <LIST>              Comma-separated 4CC mesh IDs (default: 85gi,10ph,50gu / 58cm / 20ca)\n\
         \x20   --plugins <LIST>           Optional comma-separated plugin names to layer on top of base tags\n\
         \x20   --game-types <LIST>        Comma-separated game types 0..=12 (aliases: --game-type, --modes; default: 0,2,9)\n\
         \x20   --generations <N>          NES generations (default: 8)\n\
         \x20   --population <N>           Antithetic candidates per generation (default: 8)\n\
         \x20   --eval-pairs <N>           Mirrored pairs per candidate (default: 6)\n\
         \x20   --val-pairs <N>            Validation mirrored pairs for promotion (default: 15)\n\
         \x20   --max-ticks <T>            Match time limit in ticks (default: 4500)\n\
         \x20   --seed <U64>               Trainer RNG seed (default: 20261221)\n\
         \x20   --threads <N>              Worker threads (0 = available_parallelism)\n\
         \x20   --init <TIER|TOML>         Starting parameters (default: hard)\n\
         \x20   --out <PATH.toml>          Output TOML path for best evolved parameters\n\n\
         \x20 mandrake-bot-arena imitate [options]\n\
         \x20   --films-dir <PATH>         Directory containing .m2rec recordings\n\
         \x20   --data-dir <PATH>          Myth II folder (defaults to MYTH2_DATA_DIR / auto-detect)\n\
         \x20   --extra-plugins-dir <PATH> Optional directory recursively scanned for map plugins\n\
         \x20   --epochs <N>               AdamW training epochs (default: 60)\n\
         \x20   --batch-size <N>           Mini-batch size (default: 64)\n\
         \x20   --lr <F32>                 Initial learning rate (default: 0.006)\n\
         \x20   --seed <U64>               Trainer RNG seed (default: 20261221)\n\
         \x20   --threads <N>              Worker threads for parallel film replay (default: 0)\n\
         \x20   --out <PATH.toml>          Output TOML path for quantized Q8 TacticalPolicyNet\n\n\
         \x20 mandrake-bot-arena refine-policy [options]\n\
         \x20   --game <myth2|tfl|myth3>   Game engine (default: myth2)\n\
         \x20   --init <baked|PATH.toml>   Starting TacticalPolicyNet prior (default: baked)\n\
         \x20   --data-dir <PATH>          Game folder (defaults to MYTH2/TFL/MYTH3_DATA_DIR / auto-detect)\n\
         \x20   --myth3-dir <PATH>         Optional Myth III folder (myth2 only)\n\
         \x20   --maps <LIST>              Comma-separated 4CC mesh IDs (default: 85gi,10ph,50gu / 58cm / 20ca)\n\
         \x20   --plugins <LIST>           Optional comma-separated plugin names to layer on top of base tags\n\
         \x20   --game-types <LIST>        Comma-separated game types 0..=12 (aliases: --game-type, --modes; default: 0,2,9)\n\
         \x20   --generations <N>          Self-play NES generations (default: 12)\n\
         \x20   --population <N>           Antithetic candidates per generation (default: 8)\n\
         \x20   --eval-pairs <N>           Mirrored pairs per candidate (default: 6)\n\
         \x20   --val-pairs <N>            Validation mirrored pairs for promotion (default: 15)\n\
         \x20   --max-ticks <T>            Match time limit in ticks (default: 4500)\n\
         \x20   --anchor-l2 <F64>          L2 anchor weight to imitation policy (default: 0.05)\n\
         \x20   --seed <U64>               Trainer RNG seed (default: 20261221)\n\
         \x20   --threads <N>              Worker threads (0 = available_parallelism)\n\
         \x20   --out <PATH.toml>          Output TOML path for refined Q8 TacticalPolicyNet\n\n\
         \x20 mandrake-bot-arena trace-film <FILM.m2rec> [options]\n\
         \x20   --data-dir <PATH>          Myth II folder (defaults to MYTH2_DATA_DIR / auto-detect)\n\
         \x20   --extra-plugins-dir <PATH> Optional directory recursively scanned for map plugins\n\
         \x20   --difficulty <TIER>        easy | normal | hard (default: normal)\n\
         \x20   --bots <CSV>               Override bot net IDs (comma-separated)\n\
         \x20   --bot <NET_ID>             Filter chronological trace to a single bot net ID\n\
         \x20   --every <TICKS>            Periodic trace interval in ticks (default: 300)\n\
         \x20   --max-ticks <TICKS>        Optional tick limit"
    );
}

fn cmd_bench(args: &[String]) -> anyhow::Result<()> {
    let mut game = GameKind::Myth2;
    let mut data_dir: Option<PathBuf> = None;
    let mut myth3_dir: Option<PathBuf> = None;
    let mut maps_raw: Option<String> = None;
    let mut modes_raw: Option<String> = None;
    let mut plugins_raw: Option<String> = None;
    let mut pairs = 30usize;
    let mut max_ticks = 5_400u32;
    let mut seed_base = 20_261_221u32;
    let mut threads = 0usize;
    let mut candidate_spec = String::from("hard");
    let mut baseline_spec = String::from("normal");
    let mut candidate_policy_spec = String::from("baked");
    let mut baseline_policy_spec = String::from("baked");
    let mut films_dir: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        if matches!(flag, "-h" | "--help") {
            print_usage();
            return Ok(());
        }
        let val = args
            .get(i + 1)
            .with_context(|| format!("missing value for {flag}"))?;
        match flag {
            "--game" => game = parse_arena_game_kind(val)?,
            "--data-dir" => data_dir = Some(PathBuf::from(val)),
            "--myth3-dir" => myth3_dir = Some(PathBuf::from(val)),
            "--maps" => maps_raw = Some(val.clone()),
            "--plugins" => plugins_raw = Some(val.clone()),
            "--modes" | "--game-types" | "--game-type" => modes_raw = Some(val.clone()),
            "--pairs" => pairs = val.parse().context("invalid --pairs")?,
            "--max-ticks" => max_ticks = val.parse().context("invalid --max-ticks")?,
            "--seed" => seed_base = val.parse().context("invalid --seed")?,
            "--threads" => threads = val.parse().context("invalid --threads")?,
            "--candidate" => candidate_spec = val.clone(),
            "--baseline" => baseline_spec = val.clone(),
            "--candidate-policy" => candidate_policy_spec = val.clone(),
            "--baseline-policy" => baseline_policy_spec = val.clone(),
            "--films-dir" => films_dir = Some(PathBuf::from(val)),
            other => bail!("unknown bench option {other:?}"),
        }
        i += 2;
    }

    let resolved_dir = resolve_game_dir(game, data_dir)?;
    let maps_str = maps_raw.unwrap_or_else(|| default_arena_maps(game).to_owned());
    let modes_str = modes_raw.unwrap_or_else(|| default_arena_modes(game).to_owned());
    let maps = parse_maps(&maps_str)?;
    let modes = parse_arena_game_types(&modes_str)?;
    let plugins = plugins_raw
        .as_deref()
        .map(parse_arena_plugins)
        .unwrap_or_default();
    let mut candidate = parse_params_spec(&candidate_spec, game)?;
    let mut baseline = parse_params_spec(&baseline_spec, game)?;
    let candidate_policy = apply_policy_spec(&mut candidate, &candidate_policy_spec, game)?;
    let baseline_policy = apply_policy_spec(&mut baseline, &baseline_policy_spec, game)?;

    let env = ArenaEnvironment::load_for_game_with_plugins(
        game,
        &resolved_dir,
        myth3_dir.as_deref(),
        &maps,
        &plugins,
    )?;
    let plugins_label = if plugins.is_empty() {
        String::from("none")
    } else {
        plugins.join(",")
    };
    println!(
        "Running {} mirrored benchmark: {} ({candidate_spec}, policy={candidate_policy_spec}) vs {} ({baseline_spec}, policy={baseline_policy_spec}) | {} pairs ({} games) | maps={} | game_types={modes:?} | plugins={plugins_label} | max_ticks={max_ticks}",
        game_slug(game),
        describe_tier(&candidate, game),
        describe_tier(&baseline, game),
        pairs,
        pairs * 2,
        maps_str,
    );

    let summary = run_mirrored_policy_benchmark_with_films(
        &env,
        &BenchConfig {
            maps,
            modes,
            pairs,
            seed_base,
            max_ticks,
            threads,
            candidate,
            baseline,
        },
        candidate_policy,
        baseline_policy,
        films_dir.as_deref(),
    )?;

    print_bench_summary(&candidate_spec, &baseline_spec, &summary);
    if summary.stops > 0 || summary.out_of_sync > 0 {
        bail!(
            "benchmark encountered simulation stops ({}) or OOS ({})",
            summary.stops,
            summary.out_of_sync
        );
    }
    Ok(())
}

fn cmd_train(args: &[String]) -> anyhow::Result<()> {
    let mut game = GameKind::Myth2;
    let mut data_dir: Option<PathBuf> = None;
    let mut myth3_dir: Option<PathBuf> = None;
    let mut maps_raw: Option<String> = None;
    let mut modes_raw: Option<String> = None;
    let mut plugins_raw: Option<String> = None;
    let mut generations = 8usize;
    let mut population = 8usize;
    let mut eval_pairs = 6usize;
    let mut val_pairs = 15usize;
    let mut max_ticks = 4_500u32;
    let mut seed = 20_261_221u64;
    let mut threads = 0usize;
    let mut init_spec = String::from("hard");
    let mut out_path: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        if matches!(flag, "-h" | "--help") {
            print_usage();
            return Ok(());
        }
        let val = args
            .get(i + 1)
            .with_context(|| format!("missing value for {flag}"))?;
        match flag {
            "--game" => game = parse_arena_game_kind(val)?,
            "--data-dir" => data_dir = Some(PathBuf::from(val)),
            "--myth3-dir" => myth3_dir = Some(PathBuf::from(val)),
            "--maps" => maps_raw = Some(val.clone()),
            "--plugins" => plugins_raw = Some(val.clone()),
            "--modes" | "--game-types" | "--game-type" => modes_raw = Some(val.clone()),
            "--generations" => generations = val.parse().context("invalid --generations")?,
            "--population" => population = val.parse().context("invalid --population")?,
            "--eval-pairs" => eval_pairs = val.parse().context("invalid --eval-pairs")?,
            "--val-pairs" => val_pairs = val.parse().context("invalid --val-pairs")?,
            "--max-ticks" => max_ticks = val.parse().context("invalid --max-ticks")?,
            "--seed" => seed = val.parse().context("invalid --seed")?,
            "--threads" => threads = val.parse().context("invalid --threads")?,
            "--init" => init_spec = val.clone(),
            "--out" => out_path = Some(PathBuf::from(val)),
            other => bail!("unknown train option {other:?}"),
        }
        i += 2;
    }

    let resolved_dir = resolve_game_dir(game, data_dir)?;
    let maps_str = maps_raw.unwrap_or_else(|| default_arena_maps(game).to_owned());
    let modes_str = modes_raw.unwrap_or_else(|| default_arena_modes(game).to_owned());
    let maps = parse_maps(&maps_str)?;
    let modes = parse_arena_game_types(&modes_str)?;
    let plugins = plugins_raw
        .as_deref()
        .map(parse_arena_plugins)
        .unwrap_or_default();
    let initial = parse_params_spec(&init_spec, game)?.clamped_for_hard_training();
    let env = ArenaEnvironment::load_for_game_with_plugins(
        game,
        &resolved_dir,
        myth3_dir.as_deref(),
        &maps,
        &plugins,
    )?;
    let plugins_label = if plugins.is_empty() {
        String::from("none")
    } else {
        plugins.join(",")
    };

    println!(
        "Starting {} NES training: generations={generations} population={population} eval_pairs={eval_pairs} val_pairs={val_pairs} maps={maps_str} game_types={modes:?} plugins={plugins_label} max_ticks={max_ticks}",
        game_slug(game)
    );

    let outcome = run_nes_training(
        &env,
        &TrainConfig {
            maps,
            modes,
            generations,
            population,
            eval_pairs_per_candidate: eval_pairs,
            validation_pairs: val_pairs,
            max_ticks,
            seed,
            threads,
            initial,
            checkpoint_path: out_path.clone(),
        },
    )?;

    for rep in &outcome.history {
        println!(
            "  gen {:2}: best_fit={:7.1} mean_fit={:7.1} promoted={} val_elo={} ({:.1}s)",
            rep.generation,
            rep.best_gen_fitness,
            rep.mean_gen_fitness,
            rep.promoted,
            rep.validation_elo_vs_initial
                .map_or_else(|| String::from("-"), |e| format!("{e:+.1}")),
            rep.elapsed_secs
        );
    }

    println!("\nFinal evolved HARD vs initial HARD:");
    print_bench_summary("evolved-hard", &init_spec, &outcome.final_vs_initial);

    if let Some(path) = &out_path {
        outcome
            .best_params
            .save_toml(path)
            .map_err(|e| anyhow!("{e}"))?;
        println!("Saved evolved TOML to {}", path.display());
    }

    println!(
        "\nRust constant literal:\n{}",
        outcome
            .best_params
            .to_rust_const(params_const_name_for_game(game))
    );
    Ok(())
}

fn cmd_imitate(args: &[String]) -> anyhow::Result<()> {
    let mut films_dir: Option<PathBuf> = None;
    let mut data_dir: Option<PathBuf> = None;
    let mut extra_plugins_dir: Option<PathBuf> = None;
    let mut epochs = 60usize;
    let mut batch_size = 64usize;
    let mut learning_rate = 0.006f32;
    let mut seed = 20_261_221u64;
    let mut threads = 0usize;
    let mut out_path: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        if matches!(flag, "-h" | "--help") {
            print_usage();
            return Ok(());
        }
        let val = args
            .get(i + 1)
            .with_context(|| format!("missing value for {flag}"))?;
        match flag {
            "--films-dir" => films_dir = Some(PathBuf::from(val)),
            "--data-dir" => data_dir = Some(PathBuf::from(val)),
            "--extra-plugins-dir" => extra_plugins_dir = Some(PathBuf::from(val)),
            "--epochs" => epochs = val.parse().context("invalid --epochs")?,
            "--batch-size" => batch_size = val.parse().context("invalid --batch-size")?,
            "--lr" => learning_rate = val.parse().context("invalid --lr")?,
            "--seed" => seed = val.parse().context("invalid --seed")?,
            "--threads" => threads = val.parse().context("invalid --threads")?,
            "--out" => out_path = Some(PathBuf::from(val)),
            other => bail!("unknown imitate option {other:?}"),
        }
        i += 2;
    }

    let films_dir = films_dir.context("--films-dir is required for imitate")?;
    let resolved_dir = resolve_myth2_dir(data_dir)?;

    println!(
        "Extracting human demonstrations from {} (extra_plugins={})...",
        films_dir.display(),
        extra_plugins_dir
            .as_ref()
            .map_or_else(|| String::from("none"), |p| p.display().to_string())
    );
    let dataset = extract_imitation_dataset(
        &resolved_dir,
        &films_dir,
        extra_plugins_dir.as_deref(),
        threads,
    )?;

    let st = &dataset.stats;
    println!(
        "Extraction summary:\n\
         \x20 Films found / replayed:  {} / {}  (skipped: {} missing plugin, {} stop, {} other)\n\
         \x20 Movement samples:        {}  (with 4-class formation: {})\n\
         \x20 Pairwise target samples: {}",
        st.total_films_found,
        st.films_replayed,
        st.films_skipped_missing_plugin,
        st.films_skipped_stop,
        st.films_skipped_other,
        st.total_movement_samples,
        st.total_formation_samples,
        st.total_target_pairs,
    );
    print!("  Macro distribution:     ");
    for action in MacroAction::ALL {
        print!(" {}={}", action.as_str(), st.macro_counts[action.index()]);
    }
    println!();
    print!("  Formation distribution: ");
    for form in FormationChoice::ALL {
        print!(" {}={}", form.as_str(), st.formation_counts[form.index()]);
    }
    println!();

    if dataset.films.is_empty() {
        bail!("zero valid human demonstrations extracted from films");
    }

    let cfg = ImitationTrainConfig {
        epochs,
        batch_size,
        learning_rate,
        weight_decay: 0.001,
        val_fraction_pct: 15,
        seed,
    };
    println!(
        "\nTraining TacticalPolicyNet (epochs={epochs}, batch_size={batch_size}, lr={learning_rate}, film_val_split=15%)..."
    );
    let outcome = train_imitation_policy(&dataset.films, &cfg);
    println!(
        "Split: {} train films / {} held-out validation films",
        outcome.train_films, outcome.val_films
    );
    println!(
        "Quantized Q8 Train metrics:\n\
         \x20 Macro posture:  loss {:.4} (uniform {:.4}) | top-1 {:.2}% ({} samples)\n\
         \x20 Formation:      loss {:.4} (uniform {:.4}) | top-1 {:.2}% ({} samples)\n\
         \x20 Target ranking: loss {:.4} (uniform {:.4}) | pair-acc {:.2}% ({} pairs)",
        outcome.train_metrics.macro_loss,
        outcome.train_metrics.uniform_macro_loss,
        outcome.train_metrics.macro_top1_pct,
        outcome.train_metrics.macro_samples,
        outcome.train_metrics.formation_loss,
        outcome.train_metrics.uniform_formation_loss,
        outcome.train_metrics.formation_top1_pct,
        outcome.train_metrics.formation_samples,
        outcome.train_metrics.target_loss,
        outcome.train_metrics.uniform_target_loss,
        outcome.train_metrics.target_pair_acc_pct,
        outcome.train_metrics.target_pairs,
    );
    println!(
        "Quantized Q8 Held-Out Validation metrics:\n\
         \x20 Macro posture:  loss {:.4} (uniform {:.4}) | top-1 {:.2}% ({} samples)\n\
         \x20 Formation:      loss {:.4} (uniform {:.4}) | top-1 {:.2}% ({} samples)\n\
         \x20 Target ranking: loss {:.4} (uniform {:.4}) | pair-acc {:.2}% ({} pairs)",
        outcome.val_metrics.macro_loss,
        outcome.val_metrics.uniform_macro_loss,
        outcome.val_metrics.macro_top1_pct,
        outcome.val_metrics.macro_samples,
        outcome.val_metrics.formation_loss,
        outcome.val_metrics.uniform_formation_loss,
        outcome.val_metrics.formation_top1_pct,
        outcome.val_metrics.formation_samples,
        outcome.val_metrics.target_loss,
        outcome.val_metrics.uniform_target_loss,
        outcome.val_metrics.target_pair_acc_pct,
        outcome.val_metrics.target_pairs,
    );

    if let Some(path) = &out_path {
        outcome.policy.save_toml(path).map_err(|e| anyhow!("{e}"))?;
        println!("Saved quantized Q8 policy TOML to {}", path.display());
    }

    Ok(())
}

fn cmd_refine_policy(args: &[String]) -> anyhow::Result<()> {
    let mut game = GameKind::Myth2;
    let mut init_spec = String::from("baked");
    let mut data_dir: Option<PathBuf> = None;
    let mut myth3_dir: Option<PathBuf> = None;
    let mut maps_raw: Option<String> = None;
    let mut modes_raw: Option<String> = None;
    let mut plugins_raw: Option<String> = None;
    let mut generations = 12usize;
    let mut population = 8usize;
    let mut eval_pairs = 6usize;
    let mut val_pairs = 15usize;
    let mut max_ticks = 4_500u32;
    let mut anchor_l2 = 0.05f64;
    let mut seed = 20_261_221u64;
    let mut threads = 0usize;
    let mut out_path: Option<PathBuf> = None;

    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        if matches!(flag, "-h" | "--help") {
            print_usage();
            return Ok(());
        }
        let val = args
            .get(i + 1)
            .with_context(|| format!("missing value for {flag}"))?;
        match flag {
            "--game" => game = parse_arena_game_kind(val)?,
            "--init" => init_spec = val.clone(),
            "--data-dir" => data_dir = Some(PathBuf::from(val)),
            "--myth3-dir" => myth3_dir = Some(PathBuf::from(val)),
            "--maps" => maps_raw = Some(val.clone()),
            "--plugins" => plugins_raw = Some(val.clone()),
            "--modes" | "--game-types" | "--game-type" => modes_raw = Some(val.clone()),
            "--generations" => generations = val.parse().context("invalid --generations")?,
            "--population" => population = val.parse().context("invalid --population")?,
            "--eval-pairs" => eval_pairs = val.parse().context("invalid --eval-pairs")?,
            "--val-pairs" => val_pairs = val.parse().context("invalid --val-pairs")?,
            "--max-ticks" => max_ticks = val.parse().context("invalid --max-ticks")?,
            "--anchor-l2" => anchor_l2 = val.parse().context("invalid --anchor-l2")?,
            "--seed" => seed = val.parse().context("invalid --seed")?,
            "--threads" => threads = val.parse().context("invalid --threads")?,
            "--out" => out_path = Some(PathBuf::from(val)),
            other => bail!("unknown refine-policy option {other:?}"),
        }
        i += 2;
    }

    let initial = if init_spec.eq_ignore_ascii_case("baked") {
        TacticalPolicyNet::default_for(game)
    } else {
        TacticalPolicyNet::load_toml(Path::new(&init_spec)).map_err(|e| anyhow!("{e}"))?
    };
    let resolved_dir = resolve_game_dir(game, data_dir)?;
    let maps_str = maps_raw.unwrap_or_else(|| default_arena_maps(game).to_owned());
    let modes_str = modes_raw.unwrap_or_else(|| default_arena_modes(game).to_owned());
    let maps = parse_maps(&maps_str)?;
    let modes = parse_arena_game_types(&modes_str)?;
    let plugins = plugins_raw
        .as_deref()
        .map(parse_arena_plugins)
        .unwrap_or_default();
    let env = ArenaEnvironment::load_for_game_with_plugins(
        game,
        &resolved_dir,
        myth3_dir.as_deref(),
        &maps,
        &plugins,
    )?;
    let plugins_label = if plugins.is_empty() {
        String::from("none")
    } else {
        plugins.join(",")
    };

    println!(
        "Starting {} human-anchored policy refinement: init={init_spec} generations={generations} population={population} eval_pairs={eval_pairs} val_pairs={val_pairs} anchor_l2={anchor_l2} maps={maps_str} game_types={modes:?} plugins={plugins_label} max_ticks={max_ticks}",
        game_slug(game)
    );

    let outcome = run_policy_refinement(
        &env,
        &RefinePolicyConfig {
            maps,
            modes,
            generations,
            population,
            eval_pairs_per_candidate: eval_pairs,
            validation_pairs: val_pairs,
            max_ticks,
            anchor_l2,
            seed,
            threads,
            initial,
            checkpoint_path: out_path.clone(),
        },
    )?;

    for rep in &outcome.history {
        println!(
            "  gen {:2}: best_fit={:7.1} mean_fit={:7.1} rms_drift={:.4} promoted={} val_elo={} ({:.1}s)",
            rep.generation,
            rep.best_gen_fitness,
            rep.mean_gen_fitness,
            rep.anchor_rms_drift,
            rep.promoted,
            rep.validation_elo_vs_incumbent
                .map_or_else(|| String::from("-"), |e| format!("{e:+.1}")),
            rep.elapsed_secs,
        );
    }

    println!(
        "\nRefined policy vs anchor (RMS drift {:.4}):",
        outcome.anchor_rms_drift
    );
    print_bench_summary("refined-v3", "anchor", &outcome.final_vs_initial);

    if let Some(path) = &out_path {
        outcome
            .best_policy
            .save_toml(path)
            .map_err(|e| anyhow!("{e}"))?;
        println!(
            "Saved refined quantized Q8 policy TOML to {}",
            path.display()
        );
    }

    println!(
        "\nRust constant literal:\n{}",
        outcome
            .best_policy
            .to_rust_const(policy_const_name_for_game(game))
    );
    Ok(())
}

fn cmd_trace_film(args: &[String]) -> anyhow::Result<()> {
    let mut film_path: Option<PathBuf> = None;
    let mut data_dir: Option<PathBuf> = None;
    let mut extra_plugins_dir: Option<PathBuf> = None;
    let mut difficulty = BotDifficulty::Normal;
    let mut bots_override: Option<Vec<u8>> = None;
    let mut filter_bot: Option<u8> = None;
    let mut every_ticks = 300u32;
    let mut max_ticks: Option<u32> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if matches!(arg, "-h" | "--help") {
            print_usage();
            return Ok(());
        }
        if !arg.starts_with('-') {
            if film_path.is_some() {
                bail!("unexpected extra positional argument {arg:?}");
            }
            film_path = Some(PathBuf::from(arg));
            i += 1;
            continue;
        }
        let val = args
            .get(i + 1)
            .with_context(|| format!("missing value for {arg}"))?;
        match arg {
            "--data-dir" => data_dir = Some(PathBuf::from(val)),
            "--extra-plugins-dir" => extra_plugins_dir = Some(PathBuf::from(val)),
            "--difficulty" => {
                difficulty = BotDifficulty::parse(val).ok_or_else(|| {
                    anyhow!("invalid --difficulty {val:?} (expected easy, normal, or hard)")
                })?;
            }
            "--bots" => bots_override = Some(parse_u8_csv(val)?),
            "--bot" => filter_bot = Some(val.parse().context("invalid --bot")?),
            "--every" => every_ticks = val.parse().context("invalid --every")?,
            "--max-ticks" => max_ticks = Some(val.parse().context("invalid --max-ticks")?),
            other => bail!("unknown trace-film option {other:?}"),
        }
        i += 2;
    }

    let film_path = film_path.context("missing <FILM.m2rec> path for trace-film")?;
    let resolved_dir = resolve_myth2_dir(data_dir)?;

    let report = trace_film(&TraceFilmConfig {
        film_path,
        data_dir: resolved_dir,
        extra_plugins_dir,
        difficulty,
        bots_override,
        filter_bot,
        every_ticks,
        max_ticks,
    })?;
    print!("{}", format_trace_report(&report));
    Ok(())
}

fn parse_u8_csv(raw: &str) -> anyhow::Result<Vec<u8>> {
    let mut out = Vec::new();
    for item in raw.split(',') {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let id: u8 = trimmed
            .parse()
            .with_context(|| format!("invalid bot net_id {trimmed:?}"))?;
        out.push(id);
    }
    if out.is_empty() {
        bail!("--bots requires at least one net_id");
    }
    Ok(out)
}

fn print_bench_summary(
    cand_name: &str,
    base_name: &str,
    s: &mandrake_server::bot::arena::BenchSummary,
) {
    println!(
        "Results ({cand_name} vs {base_name}):\n\
         \x20 W / L / D:            {} / {} / {}  ({} games, score {:.1}%)\n\
         \x20 Elo delta (95% CI):   {:+.1}  [{:+.1}, {:+.1}]\n\
         \x20 Damage trade ratio:   {:.3}x\n\
         \x20 Friendly-fire ratio:  cand {:.2}% | base {:.2}%\n\
         \x20 Wet-dud throw rate:   cand {:.2}% | base {:.2}%\n\
         \x20 Projectile dodge %:   cand {:.2}% | base {:.2}%\n\
         \x20 Stops / OOS:          {} / {}\n\
         \x20 Throughput:           {} ticks in {:.2}s ({:.0} ticks/sec)",
        s.wins,
        s.losses,
        s.draws,
        s.total_games,
        s.win_score_pct,
        s.elo_delta,
        s.elo_ci95_low,
        s.elo_ci95_high,
        s.damage_trade_ratio,
        s.candidate_ff_ratio_pct,
        s.baseline_ff_ratio_pct,
        s.candidate_wet_dud_pct,
        s.baseline_wet_dud_pct,
        s.candidate_dodge_pct,
        s.baseline_dodge_pct,
        s.stops,
        s.out_of_sync,
        s.total_ticks,
        s.elapsed_secs,
        s.ticks_per_sec,
    );
}

fn resolve_game_dir(game: GameKind, explicit: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    match game {
        GameKind::Myth2 => resolve_myth2_dir(explicit),
        GameKind::Tfl => resolve_env_or_conf_dir(explicit, "TFL_DATA_DIR", |p| p.tfl_data, "TFL"),
        GameKind::Myth3 => {
            resolve_env_or_conf_dir(explicit, "MYTH3_DATA_DIR", |p| p.myth3_data, "Myth III")
        }
    }
}

fn resolve_env_or_conf_dir(
    explicit: Option<PathBuf>,
    env_var: &str,
    extract: impl Fn(mandrake_conf::toml_patch::ConfiguredGamePaths) -> Option<PathBuf>,
    label: &str,
) -> anyhow::Result<PathBuf> {
    if let Some(dir) = explicit {
        return Ok(dir);
    }
    if let Some(env_dir) = std::env::var_os(env_var)
        && !env_dir.is_empty()
    {
        return Ok(PathBuf::from(env_dir));
    }
    let home_dir = mandrake_common::user_dirs::home_dir();
    let conf_name = mandrake_common::user_dirs::DEFAULT_CONF_NAME;
    let mut conf_paths = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        conf_paths.push(cwd.join(conf_name));
    }
    if let Some(exe_dir) = mandrake_common::data_dirs::portable_exe_dir() {
        conf_paths.push(exe_dir.join(conf_name));
    }
    if let Some(os_base) = mandrake_common::user_dirs::os_config_base() {
        conf_paths.push(
            os_base
                .join(mandrake_common::user_dirs::APP_DIR)
                .join(conf_name),
        );
    }
    for conf_path in conf_paths {
        if let Ok(text) = std::fs::read_to_string(&conf_path) {
            let paths = mandrake_conf::toml_patch::read_game_paths(
                &text,
                conf_path.parent(),
                home_dir.as_deref(),
            );
            if let Some(dir) = extract(paths) {
                return Ok(dir);
            }
        }
    }
    bail!("could not locate {label} game data directory; pass --data-dir <PATH> or set {env_var}")
}

fn resolve_myth2_dir(explicit: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    if let Some(dir) = explicit {
        return Ok(dir);
    }
    if let Some(env_dir) = std::env::var_os("MYTH2_DATA_DIR")
        && !env_dir.is_empty()
    {
        return Ok(PathBuf::from(env_dir));
    }
    match Config::resolve_default()? {
        ResolvedConfig::LoadedFile { config, .. } | ResolvedConfig::AutoDiscovered(config) => {
            Ok(config.data_dir)
        }
    }
}

fn parse_maps(raw: &str) -> anyhow::Result<Vec<FourCC>> {
    let mut out = Vec::new();
    for item in raw.split(',') {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let bytes = trimmed.as_bytes();
        if bytes.len() > 4 {
            bail!("map tag {trimmed:?} must be at most 4 ASCII bytes");
        }
        let mut padded = [b' '; 4];
        padded[..bytes.len()].copy_from_slice(bytes);
        out.push(FourCC::new(padded));
    }
    if out.is_empty() {
        bail!("at least one map must be provided");
    }
    Ok(out)
}

fn parse_params_spec(spec: &str, game: GameKind) -> anyhow::Result<BotParams> {
    if let Some(diff) = BotDifficulty::parse(spec) {
        return Ok(diff.params_for(game));
    }
    BotParams::load_toml(Path::new(spec)).map_err(|e| anyhow!("{e}"))
}

fn apply_policy_spec(
    params: &mut BotParams,
    spec: &str,
    game: GameKind,
) -> anyhow::Result<TacticalPolicyNet> {
    if spec.eq_ignore_ascii_case("baked") {
        Ok(TacticalPolicyNet::default_for(game))
    } else if spec.eq_ignore_ascii_case("off") {
        params.use_learned_policy = false;
        params.policy_weight_pct = 0;
        Ok(TacticalPolicyNet::ZERO)
    } else {
        params.use_learned_policy = true;
        if params.policy_weight_pct == 0 {
            params.policy_weight_pct = 85;
        }
        TacticalPolicyNet::load_toml(Path::new(spec)).map_err(|e| anyhow!("{e}"))
    }
}

fn describe_tier(p: &BotParams, game: GameKind) -> &'static str {
    if *p == BotDifficulty::Easy.params_for(game) {
        "Easy"
    } else if *p == BotDifficulty::Normal.params_for(game) {
        "Normal"
    } else if *p == BotDifficulty::Hard.params_for(game) {
        "Hard"
    } else {
        "Custom"
    }
}
