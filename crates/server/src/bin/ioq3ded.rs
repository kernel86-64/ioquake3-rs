//! Quake III Arena dedicated UDP server binary (`ioq3ded`) supporting both
//! legacy protocol `68` (Quake III 1.32b/c cross-play) and `71` (ioquake3).

use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};

use ioq3_qcommon::pak::{DEFAULT_BASEDIR, PakSet};
use ioq3_server::dedicated::{DedicatedLaunchArgs, DedicatedServerRunner};
use ioq3_server::sv_client::ProtocolCompat;
use ioq3_server::sv_loopback::LocalServer;

const USAGE: &str = "usage: ioq3ded [+map NAME] [+set CVAR VAL] [--basedir DIR] [--bind IP] [--port PORT] [--maxclients N] [--hostname NAME] [--sv-fps N] [--rcon-password PASS] [--protocol 68|71] [--ticks N]";

#[derive(Debug)]
struct BinOptions {
    launch: DedicatedLaunchArgs,
    protocol: ProtocolCompat,
    max_ticks: Option<u64>,
}

fn parse_bin_args(raw_args: &[String]) -> Result<BinOptions, String> {
    let mut forwarded: Vec<String> = Vec::with_capacity(raw_args.len());
    let mut protocol = ProtocolCompat::Legacy;
    let mut max_ticks: Option<u64> = None;
    let mut idx = 0_usize;

    while idx < raw_args.len() {
        let token = &raw_args[idx];
        match token.as_str() {
            "-h" | "--help" => return Err(USAGE.to_owned()),
            "--protocol" => {
                let Some(val) = raw_args.get(idx + 1) else {
                    return Err("--protocol requires 68 or 71".to_owned());
                };
                protocol = match val.as_str() {
                    "68" => ProtocolCompat::Legacy,
                    "71" => ProtocolCompat::Modern,
                    other => {
                        return Err(format!(
                            "unsupported --protocol {other:?} (expected 68 or 71)"
                        ));
                    }
                };
                idx += 2;
            }
            "--ticks" => {
                let Some(val) = raw_args.get(idx + 1) else {
                    return Err("--ticks requires a non-negative integer".to_owned());
                };
                let parsed = val
                    .parse::<u64>()
                    .map_err(|e| format!("invalid --ticks {val:?}: {e}"))?;
                max_ticks = Some(parsed);
                idx += 2;
            }
            _ => {
                forwarded.push(token.clone());
                idx += 1;
            }
        }
    }

    let mut launch = DedicatedLaunchArgs::parse_args(&forwarded).map_err(|e| e.to_string())?;
    if launch.map.is_none() {
        launch.map = Some("q3dm1".to_owned());
    }
    Ok(BinOptions {
        launch,
        protocol,
        max_ticks,
    })
}

fn run_server(options: &BinOptions) -> Result<(), Box<dyn std::error::Error>> {
    let basedir = options
        .launch
        .basedir
        .clone()
        .unwrap_or_else(|| PathBuf::from(DEFAULT_BASEDIR));
    let map_name = options.launch.map.as_deref().unwrap_or("q3dm1");
    let paks = PakSet::open(&basedir)?;

    let mut config = options.launch.to_local_server_config();
    config.protocol_compat = options.protocol;
    config.protocol = match options.protocol {
        ProtocolCompat::Legacy => 68,
        ProtocolCompat::Modern => 71,
    };

    let local = LocalServer::spawn_from_pak_set(map_name, &paks, config)?;
    let mut runner =
        DedicatedServerRunner::bind_with_local_server(options.launch.bind_addr(), local)?;
    if let Some(ref password) = options.launch.rcon_password {
        runner.set_rcon_password(Some(password.clone()));
    }

    let bound = runner.local_addr()?;
    let proto_num = match options.protocol {
        ProtocolCompat::Legacy => 68,
        ProtocolCompat::Modern => 71,
    };
    eprintln!(
        "ioq3ded (Rust): listening on {bound} map={map_name} protocol={proto_num} maxclients={} sv_fps={}",
        options.launch.max_clients, options.launch.sv_fps
    );

    let tick_ms = (1000 / options.launch.sv_fps.max(1)).clamp(5, 100);
    let sleep_dur = Duration::from_millis(u64::try_from(tick_ms).unwrap_or(50));
    let start = Instant::now();
    let mut prev_ms = 0_i32;
    let mut ticks = 0_u64;

    loop {
        if let Some(limit) = options.max_ticks
            && ticks >= limit
        {
            let _ = runner.send_shutdown_heartbeats();
            eprintln!("ioq3ded (Rust): completed {ticks} ticks cleanly.");
            return Ok(());
        }

        let elapsed_ms = i32::try_from(start.elapsed().as_millis()).unwrap_or(i32::MAX);
        let dt_ms = elapsed_ms.saturating_sub(prev_ms).max(tick_ms);
        prev_ms = elapsed_ms;

        let stats = runner.poll_and_step(elapsed_ms, dt_ms)?;
        if stats.packets_received > 0 {
            eprintln!(
                "ioq3ded: tick={ticks} in={} out={} active_clients={}",
                stats.packets_received, stats.packets_sent, stats.active_clients
            );
        }

        ticks = ticks.saturating_add(1);
        if options.max_ticks.is_none_or(|limit| ticks < limit) {
            thread::sleep(sleep_dur);
        }
    }
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let options = match parse_bin_args(&raw_args) {
        Ok(opts) => opts,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };
    match run_server(&options) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("ioq3ded: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_crossplay_protocol_and_ticks_flags() {
        let args: Vec<String> = [
            "+map",
            "q3dm17",
            "--port",
            "27961",
            "--protocol",
            "68",
            "--ticks",
            "5",
            "--maxclients",
            "16",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let parsed = parse_bin_args(&args).expect("parse ioq3ded args");
        assert_eq!(parsed.launch.map.as_deref(), Some("q3dm17"));
        assert_eq!(parsed.launch.port, 27961);
        assert_eq!(parsed.launch.max_clients, 16);
        assert_eq!(parsed.protocol, ProtocolCompat::Legacy);
        assert_eq!(parsed.max_ticks, Some(5));
    }
}
