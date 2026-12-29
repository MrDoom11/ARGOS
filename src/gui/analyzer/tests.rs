use super::*;
use std::fs;
use std::io::Write;

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("argos-analysis-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("log.txt");
        let mut file = fs::File::create_new(&path).unwrap();
        writeln!(file, "# ARGOS test | 2026-01-01_23-59-59-900 | teste").unwrap();
        writeln!(
            file,
            "23:59:59.910\t10\tsensor\tcpu-usage\tSistema\t12.5\t%"
        )
        .unwrap();
        writeln!(file,"23:59:59.920\t20\tapps\t1\n23:59:59.920\t20\tpresente\t7\ttest.exe\n23:59:59.920\t20\tapp\t7\ttest.exe\t4\t16\t-\t-\t8\t-\n23:59:59.920\t20\ttop\tapps-cpu\ttest.exe\t4\t%\n23:59:59.920\t20\ttop\tapps-disk\ttest.exe\t8\tMiB/s").unwrap();
        for _ in 0..2100 {
            writeln!(file, "# {}", "a".repeat(128)).unwrap();
        }
        writeln!(file,"00:00:00.000\t100\tapps\t1\n00:00:00.000\t100\ttop\tapps-cpu\ttest.exe\t4\t%\n00:00:00.000\t100\ttop\tapps-network\t\tsem permissão\tMbps").unwrap();
        writeln!(file,"00:00:00.010\t110\tapps\t1\n00:00:00.010\t110\tapp\t7\ttest.exe\t0\t16\t-\t-\t.\t.\n00:00:00.010\t110\ttop\tapps-cpu\t\t0\t%").unwrap();
        writeln!(
            file,
            "00:00:00.020\t120\tapps\t1\n00:00:00.020\t120\ttop\tapps-disk\ttest.exe\t8\tMiB/s"
        )
        .unwrap();
        writeln!(file,"00:00:00.030\t130\tapps\t1\n00:00:00.030\t130\tfechou\t7\ttest.exe\n00:00:00.030\t130\tabriu\t7\ttest.exe\n00:00:00.030\t130\tapp\t7\ttest.exe\t-\t50\t-\t-\t.\t.\n00:00:00.030\t130\ttop\tapps-cpu\t\tpendente\t%\n00:00:00.030\t130\ttop\tapps-disk\t\t0\tMiB/s").unwrap();
        writeln!(file,"00:00:00.200\t300\tsensor\tcpu-usage\tSistema\tindisponível\t%\n23:59:59.900\t0\tsensor\tcpu-usage\tSistema\t0\t%").unwrap();
        write!(file, "00:00:00.201\t301\tsensor\tcpu-usage\tSistema\t8").unwrap();
        Self(path)
    }
    fn log(&self) -> Log {
        Log::open(&self.0, &|| false).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        let _ = fs::remove_dir(self.0.parent().unwrap());
    }
}

#[test]
fn revisions_are_replaced_across_blocks_and_correlated_with_real_pid_ticks() {
    let f = Fixture::new();
    let mut data = String::from(concat!(
        "# ARGOS 0.6.0-rc.3 | revisão\n",
        "10:00:00.000\t0\tapps\t1\n",
        "10:00:00.000\t0\tpresente\t7\tgame.exe\n",
        "10:00:00.000\t0\tapp\t7\tgame.exe\t21\t50\t24\t100\t.\t.\n",
        "10:00:00.000\t0\ttop\tapps-cpu\tgame.exe\t21\t%\n",
        "10:00:00.300\t300\tsensor\tpresent-fps\tPID 7\t5.949\tFPS\n",
        "10:00:00.300\t300\tsensor\tpresent-frametime\tPID 7\t35\tms\n"
    ));
    data.push_str(&format!("# {}\n", "x".repeat(128)).repeat(2100));
    data.push_str(concat!(
        "10:00:00.380\t380\tsensor\tcpu-usage\tSistema\t100\t%\n",
        "10:00:00.300\t300\tsensor\tpresent-fps\tPID 7\t7.368\tFPS\n",
        "10:00:00.300\t300\tsensor\tpresent-frametime\tPID 7\t240\tms\n",
        "10:00:00.402\t402\tapps\t1\n",
        "10:00:00.402\t402\tapp\t7\tgame.exe\t83\t50\t24\t100\t.\t.\n",
        "10:00:00.402\t402\ttop\tapps-cpu\tgame.exe\t83\t%\n",
        "10:00:00.500\t500\tsensor\tpresent-fps\tPID 7\t70\tFPS\n",
        "10:00:00.998\t998\tsensor\tcpu-temperature\tCPU\t75\t°C\n",
        "# Fim | lotes perdidos: 0\n"
    ));
    fs::write(&f.0, data).unwrap();
    let mut log = f.log();
    let mut q = log.info.initial();
    q.sensor = log
        .info
        .sensors
        .iter()
        .position(|s| s.key == "present-fps")
        .unwrap();
    let v = log.view(q, &|| false).unwrap();
    assert_eq!(
        (
            v.primary.stats.count,
            v.primary.stats.min,
            v.primary.stats.max
        ),
        (2, 7.368, 70.)
    );
    q.from = 250;
    q.to = 410;
    q.cursor = 300;
    let out = f.0.with_file_name("focus.csv");
    log.export(q, Format::Csv, &out, &|| false).unwrap();
    let text = fs::read_to_string(&out).unwrap();
    fs::remove_file(&out).unwrap();
    assert_eq!(text.lines().count(), 2);
    assert!(text.contains(";7,368;"));
    log.export(q, Format::Report, &out, &|| false).unwrap();
    let report = fs::read_to_string(&out).unwrap();
    fs::remove_file(&out).unwrap();
    assert!(report.contains("# perfil\tgame.exe\t7\t250\t410\t83.00\t83.00"));
    assert!(report.contains("game.exe\t7\t7.37\t240.00\t100.00\t83.00\t-"));
    assert!(!report.contains("5.949"));
}

#[test]
fn report_replays_routes_before_left_edge_and_bills_network_by_effective_window() {
    let f = Fixture::new();
    fs::write(
        &f.0,
        concat!(
            "# ARGOS test | RC4\n",
            "10:00:00.000\t0\tapps\t1\n",
            "10:00:00.000\t0\tpresente\t7\tgame.exe\n",
            "10:00:00.100\t100\talvo\tPID 7\t1\tICMP\n",
            "10:00:00.400\t400\tsensor\tnetwork-download\tNIC\t999\tMbps\n",
            "10:00:00.500\t500\tsensor\tgame-server-latency\tPID 7\tsem resposta ICMP\tms\t202\n",
            "10:00:00.600\t600\tsensor\tnetwork-download\tNIC\t5\tMbps\n",
            "10:00:00.800\t800\tsensor\tnetwork-download\tNIC\t7\tMbps\n",
            "10:00:00.900\t900\tsensor\tnetwork-upload\tNIC\t2\tMbps\n",
            "10:00:00.990\t990\tsensor\tgame-server-latency\tPID 7\t42\tms\n",
            "10:00:01.005\t1005\tsensor\tnetwork-download\tNIC\t999\tMbps\n",
            "10:00:01.100\t1100\talvo\tPID 7\t2\tTCP\n",
            "10:00:01.200\t1200\tsensor\tgame-server-latency\tPID 7\t13\tms\n",
            "10:00:01.300\t1300\tsensor\tpresent-fps\tPID 1\tpendente\tFPS\n",
            "10:00:01.301\t1301\tsensor\tpresent-fps\tPID 2\tpendente\tFPS\n",
            "10:00:02.100\t2100\tapps\t1\n",
            "10:00:02.100\t2100\tjanela-rede\t0\t1000\n",
            "10:00:02.100\t2100\tapp\t7\tgame.exe\t4\t50\t-\t-\t.\t8\n",
            "10:00:02.100\t2100\ttop\tapps-network\tgame.exe\t8\tMbps\n",
            "# Fim | lotes perdidos: 0\n"
        ),
    )
    .unwrap();
    let mut log = f.log();
    assert_eq!(log.info.warnings, 0);
    let mut q = log.info.initial();
    q.from = 500;
    let out = f.0.with_file_name("summary.txt");
    log.export(q, Format::Report, &out, &|| false).unwrap();
    let report = fs::read_to_string(&out).unwrap();
    fs::remove_file(&out).unwrap();
    assert!(report.contains("PID 7\t1\tICMP\t1\t500\t990\t1\t2\t2\t42.00\t33.33\tcobertura baixa"));
    assert!(report.contains("PID 7\t2\tTCP\t1\t1200\t1200\t1\t0\t-\t13.00"));
    assert!(report.contains("sem_dados\tpresent-fps\tpendente\t2\t2"));
    assert!(report.contains("Rede\t1\tgame.exe\t0.500000\tMB\t500"));
    assert!(report.contains("# atenção_rede\tPID 7\t50.00%"));
    assert!(report.contains("2100\tgame.exe\t8.00\tETW\t500\t1000\tNIC\t6.00\t2\t2.00\t1"));
    q.to = 800;
    q.cursor = 750;
    log.export(q, Format::Report, &out, &|| false).unwrap();
    let clipped = fs::read_to_string(&out).unwrap();
    fs::remove_file(&out).unwrap();
    assert!(clipped.contains("Rede\t1\tgame.exe\t0.300000\tMB\t300"));
    assert!(!clipped.contains("2100\tgame.exe"));
    assert!(!clipped.contains("PID 7\t2\tTCP"));
}

#[test]
fn delayed_traffic_honors_pid_reuse_and_counts_each_window_once() {
    let f = Fixture::new();
    fs::write(
        &f.0,
        concat!(
            "# ARGOS test | RC12\n",
            "00:00:00.000\t0\tsensor\tcpu-usage\tCPU\t9\t%\n",
            "00:00:00.000\t0\tapps\t2\n",
            "00:00:00.000\t0\tpresente\t7\told.exe\n",
            "00:00:00.000\t0\tpresente\t8\tlive.exe\n",
            "00:00:03.000\t3000\tfechou\t7\told.exe\n",
            "00:00:03.000\t3000\tabriu\t7\tlater.exe\n",
            "00:00:06.000\t6000\tapps\t2\n",
            "00:00:06.000\t6000\tjanela-rede\t0\t1000\n",
            "00:00:06.000\t6000\tapp\t7\tlater.exe\t3\t20\t-\t-\t.\t80\n",
            "00:00:06.000\t6000\tapp\t8\tlive.exe\t1\t20\t-\t-\t.\t8\n",
            "00:00:06.000\t6000\ttop\tapps-network\tlater.exe\t80\tMbps\n",
            "00:00:06.000\t6000\ttop\tapps-network\tlive.exe\t8\tMbps\n",
            "00:00:07.000\t7000\tapps\t2\n",
            "00:00:07.000\t7000\tjanela-rede\t1000\t2000\n",
            "00:00:07.000\t7000\tapp\t8\tlive.exe\t2\t.\t-\t-\t.\t.\n",
            "00:00:07.000\t7000\ttop\tapps-network\tlive.exe\t8\tMbps\n",
            "# Fim | lotes perdidos: 0\n"
        ),
    )
    .unwrap();
    let mut log = f.log();
    let mut q = log.info.initial();
    q.from = 500;
    q.to = 1500;
    q.cursor = 1000;
    let out = f.0.with_file_name("lag.txt");
    log.export(q, Format::Report, &out, &|| false).unwrap();
    let text = fs::read_to_string(&out).unwrap();
    fs::remove_file(&out).unwrap();
    assert!(text.contains("Rede\t1\tlive.exe\t1.000000\tMB\t1000"));
    assert!(!text.contains("later.exe"));
    assert!(!text.contains("# ranking\tCPU\t1"));
    assert!(!text.contains("# ranking\tRede\t2"));
}

#[test]
fn rc5_report_distinguishes_silence_and_failure_from_recovery_and_keeps_measured_volumes() {
    let f = Fixture::new();
    fs::write(&f.0,concat!(
        "# ARGOS 0.6.0-rc.5 | teste\n",
        "# ambiente\tARGOS\tPID\t42\n",
        "23:59:59.000\t0\tapps\t2\n",
        "23:59:59.000\t0\tpresente\t42\targos.exe\n",
        "23:59:59.000\t0\tpresente\t7\tgame.exe\n",
        "23:59:59.000\t0\tapp\t42\targos.exe\t0.5\t32\t0\t0\t.\t.\n",
        "23:59:59.000\t0\tsensor\tnetwork-download\tNIC\t0\tMbps\n",
        "23:59:59.000\t0\tsensor\tstorage-read\tC\t0\tMiB/s\n",
        "23:59:59.500\t500\talvo\tPID 7\t1\tICMP\n",
        "23:59:59.500\t500\tsensor\tgame-server-latency\tPID 7\tsem resposta ICMP\tms\t250\n",
        "23:59:59.500\t500\tsensor\tpresent-fps\tPID 7\tindisponível · DXGI Win32 1450\tFPS\t200\n",
        "00:00:00.000\t1000\tsensor\tpresent-fps\tPID 7\t60\tFPS\n",
        "00:00:00.000\t1000\tsensor\tpresent-frametime\tPID 7\t200\tms\n",
        "00:00:00.000\t1000\tsensor\tnetwork-download\tNIC\t8\tMbps\n",
        "00:00:00.000\t1000\tsensor\tstorage-read\tC\t4\tMiB/s\n",
        "00:00:00.000\t1000\tapps\t2\n",
        "00:00:00.000\t1000\trede-atraso\t3\t555\n",
        "00:00:00.000\t1000\ttop\tapps-cpu\tgame.exe\t70\t%\n",
        "00:00:00.000\t1000\ttop\tapps-ram\tgame.exe\t500\tMiB\n",
        "00:00:00.100\t1100\tsensor\tpresent-fps\tPID 7\t30\tFPS\n",
        "00:00:00.100\t1100\tsensor\tpresent-frametime\tPID 7\t50\tms\n",
        "00:00:00.200\t1200\tsensor\tpresent-fps\tPID 7\t120\tFPS\n",
        "00:00:00.200\t1200\tsensor\tpresent-frametime\tPID 7\t12\tms\n",
        "00:00:01.000\t2000\tsensor\tstorage-read\tC\tindisponível\tMiB/s\n",
        "00:00:02.000\t3000\tsensor\tstorage-read\tC\t150\tMiB/s\n",
        "# Fim | lotes perdidos: 0\n"
    )).unwrap();
    let mut log = f.log();
    assert_eq!(log.info.warnings, 0);
    let mut q = log.info.initial();
    q.from = 500;
    let out = f.0.with_file_name("rc5.txt");
    log.export(q, Format::Report, &out, &|| false).unwrap();
    let report = fs::read_to_string(&out).unwrap();
    fs::remove_file(out).unwrap();
    for expected in [
        "23:59:59.500\t500\t700\t500\t00:00:00.000\t1000\t2\t2\tindisponível · DXGI Win32 1450",
        "sem resposta ICMP, perda desconhecida",
        "# fps_faixas\tPID 7\t3\t0\t1\t1\t0\t1\t66.67",
        "# picos_quadro\tPID 7\t3\t2\t2\t1\t1",
        "# volume\tnetwork-download\tNIC\t0.500\tMB\t500",
        "# volume\tstorage-read\tC\t2.000\tMiB\t500",
        "3 eventos fora da janela\t555 bytes excluídos",
        "# argos\t42\t0.50\t0.50\t32.00\t32.00\t1\t1",
        "PID do coletor",
    ] {
        assert!(report.contains(expected), "ausente {expected}");
    }
}

#[test]
fn rc6_separates_failure_reasons_waits_and_process_lifetimes() {
    let f = Fixture::new();
    fs::write(&f.0,concat!(
        "# ARGOS 0.6.0-rc.6 | teste\n",
        "10:00:00.000\t0\tpresente\t7\tgame.exe\n",
        "10:00:00.000\t0\tpresente\t11\tExampleAntiCheat.exe\n",
        "10:00:00.020\t20\tabriu\t8\tEAAntiCheat.GameService.exe\n",
        "10:00:00.025\t25\tsensor\tgame-server-latency\tPID 7\t35\tms\n",
        "10:00:00.030\t30\tsensor\tpresent-fps\tPID 7\tindisponível · StartTraceW · Win32 1450 · tentativa falhou\tFPS\n",
        "10:00:00.040\t40\tsensor\tpresent-fps\tPID 7\tindisponível · StartTraceW · Win32 1450 · aguardando nova tentativa\tFPS\t5,10\n",
        "10:00:00.060\t60\tfechou\t8\tEAAntiCheat.GameService.exe\n",
        "10:00:00.070\t70\tsensor\tpresent-fps\tPID 7\tindisponível · EnableTraceEx2 DXGI · Win32 5 · tentativa falhou\tFPS\n",
        "10:00:00.080\t80\tsensor\tpresent-fps\tPID 7\tindisponível · EnableTraceEx2 DXGI · Win32 5 · sem nova tentativa\tFPS\t10,30\n",
        "10:00:00.100\t100\tfechou\t7\tgame.exe\n",
        "10:00:00.055\t55\tsensor\tgame-server-latency\tPID 7\tindisponível\tms\t55,65\n",
        "10:00:00.120\t120\tsensor\tgpm-fp32\tNVIDIA\terro GPM · inválido · tentativa falhou\t%\n",
        "10:00:00.150\t150\tsensor\tgpm-fp32\tNVIDIA\terro GPM · inválido · aguardando nova tentativa\t%\t10\n",
        "10:00:00.200\t200\tabriu\t7\tother.exe\n",
        "10:00:00.210\t210\tsensor\tgame-server-latency\tPID 7\t42\tms\n",
        "# Fim | lotes perdidos: 0\n"
    )).unwrap();
    let mut log = f.log();
    let mut q = log.info.initial();
    q.sensor = log
        .info
        .sensors
        .iter()
        .position(|s| s.key == "game-server-latency")
        .unwrap();
    q.to = 190;
    q.cursor = 190;
    let view = log.view(q, &|| false).unwrap();
    assert_eq!(
        (view.primary.stats.count, view.primary.stats.missing),
        (1, 1)
    );
    let out = f.0.with_file_name("rc6.txt");
    log.export(q, Format::Report, &out, &|| false).unwrap();
    let report = fs::read_to_string(&out).unwrap();
    fs::remove_file(&out).unwrap();
    assert!(report.contains("# atenção_rede\tPID 7\t50.00%"));
    assert!(
        report
            .lines()
            .any(|s| s.starts_with("# perfil\tgame.exe\t7\t") && s.ends_with("\t35.00\t50.00"))
    );
    assert!(report.contains("# falha\tpresent-fps\tPID 7\t2\tmaior encerrada\t10:00:00.030\t30\t50\t20\t-\t-\t4\t7\tindisponível · StartTraceW"));
    assert!(report.contains("# falha\tpresent-fps\tPID 7\t2\túltima sem retorno\t10:00:00.070\t70\t90\t20\t-\t-\t3\t7\tindisponível · EnableTraceEx2"));
    assert!(report.contains("# tentativas\tpresent-fps\tPID 7\t2\t3\t2"));
    assert!(report.contains("# tentativas\tgpm-fp32\tNVIDIA\t1\t2\t0"));
    assert!(report.contains("# coincidência\tEAAntiCheat.GameService.exe\t8\tFPS\tPID 7\t30\t30"));
    assert_eq!(report.matches("# coincidência\t").count(), 2);
    q.from = 101;
    q.to = 210;
    q.cursor = 210;
    log.export(q, Format::Csv, &out, &|| false).unwrap();
    let csv = fs::read_to_string(&out).unwrap();
    fs::remove_file(&out).unwrap();
    assert_eq!(csv.lines().count(), 2);
    assert!(csv.contains(";210;"));
}

#[test]
fn rc7_reports_route_specific_latency_actual_probes_and_etw_diagnostics() {
    let f = Fixture::new();
    fs::write(&f.0,concat!(
        "# ARGOS 0.6.0-rc.7 | teste\n",
        "# ambiente\tinício do log\tETW por aplicativo\tativa para rede\n",
        "10:00:00.000\t0\tapps\t2\n",
        "10:00:00.000\t0\tpresente\t7\tgame.exe\n",
        "10:00:00.000\t0\tpresente\t8\tEAAntiCheat.GameService.exe\n",
        "10:00:00.000\t0\ttop\tapps-disk\t\tsem permissão · ETW · ControlTraceW UPDATE · Win32 5 · tentativa falhou\tMiB/s\n",
        "10:00:00.100\t100\talvo\tPID 7\t1\tICMP\n",
        "10:00:00.200\t200\tsensor\tgame-server-latency\tPID 7\tpendente\tms\n",
        "10:00:00.300\t300\tsensor\tgame-server-latency\tPID 7\t180\tms\n",
        "10:00:00.750\t750\tsensor\tgame-server-latency\tPID 7\tsem resposta ICMP · pausa de 2 s\tms\n",
        "10:00:01.000\t1000\tapps\t2\n",
        "10:00:01.000\t1000\trede-atraso\t3\t111\t3210\t4\t12\t16000\n",
        "10:00:01.000\t1000\ttop\tapps-disk\t\tsem permissão · ETW · ControlTraceW UPDATE · Win32 5 · aguardando nova tentativa\tMiB/s\n",
        "10:00:01.500\t1500\talvo\tPID 7\t2\tICMP\n",
        "10:00:01.600\t1600\tsensor\tgame-server-latency\tPID 7\tsem resposta ICMP\tms\t350\n",
        "10:00:02.000\t2000\talvo\tPID 7\t3\tTCP\n",
        "10:00:02.000\t2000\tsensor\tgame-server-latency\tPID 7\t20\tms\n",
        "10:00:02.100\t2100\tsensor\tpresent-fps\tPID 7\t60\tFPS\n",
        "# Fim | lotes perdidos: 0\n"
    )).unwrap();
    let mut log = f.log();
    let mut q = log.info.initial();
    q.sensor = log
        .info
        .sensors
        .iter()
        .position(|s| s.key == "game-server-latency")
        .unwrap();
    let out = f.0.with_file_name("rc7.txt");
    log.export(q, Format::Report, &out, &|| false).unwrap();
    let report = fs::read_to_string(&out).unwrap();
    fs::remove_file(&out).unwrap();
    for expected in [
        "ETW por aplicativo\tativa para rede",
        "# rede_método\tPID 7\tICMP\t2\t1\t1\t4\t3\t25.00\t1",
        "# rede_método\tPID 7\tTCP\t1\t1\t0\t-\t-\t-\t-",
        "PID 7\t1\tICMP\t1\t200\t750\t1\t2\t1\t180.00\t33.33",
        "PID 7\t2\tICMP\t1\t1600\t1950\t0\t2\t2\t-\t0.00\tsem resposta ICMP, perda desconhecida",
        "múltiplos, ver rede_alvo\t-\t33.33",
        "game-server-latency (ICMP 1)",
        "# tentativas\tapps-disk\ttop 1\t1\t1\t0",
        "# coincidência\tEAAntiCheat.GameService.exe\t8\tETW por aplicativo\ttop 1\t0\t0",
        "# janela_ETW\t4\t12\t16000\t3210",
    ] {
        assert!(report.contains(expected), "ausente {expected} em {report}");
    }
    assert!(!report.contains("\t100.000000\t"));
    q.from = 1850;
    log.export(q, Format::Report, &out, &|| false).unwrap();
    let sub = fs::read_to_string(&out).unwrap();
    fs::remove_file(out).unwrap();
    assert!(sub.contains("# rede_método\tPID 7\tICMP\t1\t0\t0\t1\t1\t0.00\t0"));
    assert!(!sub.contains("# janela_ETW"));
    assert!(!sub.contains("# coincidência"));
}

#[test]
fn rc8_counts_announced_pauses_once_and_separates_new_routes_and_real_gaps() {
    let f = Fixture::new();
    fs::write(&f.0, concat!(
        "# ARGOS 0.6.0-rc.7 | teste\n",
        "10:00:00.000\t0\talvo\tPID 7\t24\tICMP\n",
        "10:00:00.100\t100\tsensor\tgame-server-latency\tPID 7\tsem resposta ICMP · pausa de 8 s\tms\n",
        "10:00:08.500\t8500\tsensor\tgame-server-latency\tPID 7\tsem resposta ICMP · pausa de 16 s\tms\n",
        "10:00:25.000\t25000\tsensor\tgame-server-latency\tPID 7\tsem resposta ICMP · pausa de 30 s\tms\t31000,62000\n",
        "10:01:28.000\t88000\talvo\tPID 7\t25\tICMP\n",
        "10:01:28.000\t88000\tsensor\tgame-server-latency\tPID 7\tsem resposta ICMP · pausa de 30 s\tms\n",
        "10:02:03.001\t123001\tsensor\tgame-server-latency\tPID 7\tsem resposta ICMP · pausa de 30 s\tms\n",
        "10:02:34.000\t154000\tsensor\tgame-server-latency\tPID 7\t42\tms\n",
        "# Fim | lotes perdidos: 0\n"
    )).unwrap();
    let mut log = f.log();
    let out = f.0.with_file_name("pausas.txt");
    log.export(log.info.initial(), Format::Report, &out, &|| false)
        .unwrap();
    let report = fs::read_to_string(&out).unwrap();
    fs::remove_file(out).unwrap();
    assert!(report.contains("# rede_método\tPID 7\tICMP\t2\t1\t0\t8\t7\t12.50\t7"));
    assert!(report.contains("# falha\tgame-server-latency\tPID 7\t3\tmaior encerrada\t10:00:00.100\t100\t87000\t86900\t-\t-\t5\t7\tsem resposta ICMP"));
    assert!(
        report.contains("\t123001\t123001\t30999\t10:02:34.000\t154000\t1\t7\tsem resposta ICMP")
    );
}

#[test]
fn rc8_separates_fps_waits_and_local_discovery_errors_from_probe_timeouts() {
    let f = Fixture::new();
    fs::write(&f.0, concat!(
        "# ARGOS 0.6.0-rc.8 | teste\n",
        "10:00:00.000\t0\tapps\t2\n",
        "10:00:00.000\t0\tpresente\t7\tgame.exe\n",
        "10:00:00.000\t0\tpresente\t8\tEAAntiCheat.GameService.exe\n",
        "10:00:00.100\t100\tsensor\tpresent-fps\tPID 7\tpendente · Aguardando o primeiro quadro DirectX\tFPS\n",
        "10:00:00.200\t200\tsensor\tpresent-fps\tPID 7\tpendente · Aguardando outro quadro para calcular FPS\tFPS\n",
        "10:00:00.300\t300\tsensor\tpresent-fps\tPID 7\t60\tFPS\n",
        "10:00:02.500\t2500\tsensor\tpresent-fps\tPID 7\tpendente · Sem novos quadros DirectX\tFPS\n",
        "10:00:11.000\t11000\tsensor\tpresent-fps\tPID 7\tpendente · Possível ociosidade após 10 s sem novos quadros\tFPS\t100,200\n",
        "10:00:11.300\t11300\tsensor\tpresent-fps\tPID 7\tpendente\tFPS\n",
        "10:00:12.000\t12000\tsensor\tpresent-fps\tPID 7\tindisponível · StartTraceW · Win32 5 · tentativa falhou\tFPS\n",
        "10:00:12.100\t12100\talvo\tPID 7\t0\tdesconhecido\n",
        "10:00:12.100\t12100\tsensor\tgame-server-latency\tPID 7\tindisponível · descoberta de ping · ETW · StartTraceW · Win32 5 · acesso negado · tentativa falhou\tms\n",
        "10:00:12.200\t12200\tsensor\tgame-server-latency\tPID 7\tindisponível · descoberta de ping · ETW · StartTraceW · Win32 5 · acesso negado · aguardando nova tentativa\tms\t100,200\n",
        "10:00:17.100\t17100\talvo\tPID 7\t1\tICMP\n",
        "10:00:17.100\t17100\tsensor\tgame-server-latency\tPID 7\t20\tms\n",
        "# Fim | lotes perdidos: 0\n"
    )).unwrap();
    let mut log = f.log();
    let out = f.0.with_file_name("estados.txt");
    log.export(log.info.initial(), Format::Report, &out, &|| false)
        .unwrap();
    let report = fs::read_to_string(&out).unwrap();
    fs::remove_file(out).unwrap();
    for expected in [
        "# estado_fps\tPID 7\t1\t2\t1\t3\t1\t1",
        "# falha\tpresent-fps\tPID 7\t1\t",
        "# falha\tgame-server-latency\tPID 7\t1\t",
        "# tentativas\tgame-server-latency\tPID 7\t1\t3\t0",
        "# coincidência\tEAAntiCheat.GameService.exe\t8\tdescoberta de ping\tPID 7\t12100\t12100",
        "# rede_método\tPID 7\tICMP\t1\t1\t0\t1\t0\t100.00\t0",
    ] {
        assert!(report.contains(expected), "ausente {expected} em {report}");
    }
}

#[test]
fn recordings_separate_high_periods_across_dropped_batches() {
    let f = Fixture::new();
    fs::write(
        &f.0,
        concat!(
            "# ARGOS test | RC3\n",
            "00:00:00.000\t0\tsensor\tcpu-usage\tTeste\t95\t%\n",
            "00:00:00.200\t200\tsensor\tcpu-usage\tTeste\t95\t%\n",
            "# Fila cheia. 1 lotes perdidos.\n",
            "00:00:00.600\t600\tsensor\tcpu-usage\tTeste\t95\t%\n",
            "00:00:00.800\t800\tsensor\tcpu-usage\tTeste\t95\t%\n",
            "# Fim | lotes perdidos: 1\n",
        ),
    )
    .unwrap();
    let mut log = f.log();
    let out = f.0.with_file_name("test.txt");
    log.export(log.info.initial(), Format::Report, &out, &|| false)
        .unwrap();
    let text = fs::read_to_string(&out).unwrap();
    fs::remove_file(&out).unwrap();
    assert!(text.contains("\t90\t4\t400\t200\t0\t100.00\n"));
    assert!(text.contains("foco\t95.000000\t95.000000\t90\t4\t400\t200\t0\n"));
}

#[test]
fn synthetic_notebook_round_trip_preserves_measurements_and_missing_samples() {
    let f = Fixture::new();
    let raw = crate::watch::tests::simulated_notebook_log();
    fs::write(&f.0, &raw).unwrap();
    let mut log = f.log();
    let info = log.info.clone();
    assert_eq!((info.end, info.warnings, info.lost), (60000, 0, Some(0)));
    assert_eq!(info.sensors.len(), 16 + 2 * 11);
    let mut q = info.initial();
    let select = |key: &str, source: &str| {
        info.sensors
            .iter()
            .position(|s| s.key == key && s.source == source)
            .unwrap_or_else(|| panic!("missing {key} for {source}"))
    };
    for (i, sensor) in info.sensors.iter().enumerate() {
        q.sensor = i;
        let stats = log.view(q, &|| false).unwrap().primary.stats;
        assert_eq!(stats.count + stats.missing, 61, "{}", sensor.name());
        assert!(!matches!(
            sensor.key.as_str(),
            "gpu-power" | "gpu-nvenc" | "gpu-nvdec"
        ));
    }
    let power = crate::watch::POWER_SOURCE;
    let integrated = "Intel integrada simulada";
    let discrete = "Intel dedicada simulada";
    for (key, source, sec, expected) in [
        ("battery-level", power, 0, Some(50.)),
        ("battery-health", power, 0, Some(90.)),
        ("battery-voltage", power, 0, Some(12.)),
        ("battery-current", power, 10, Some(-3.)),
        ("battery-current", power, 21, Some(1.5)),
        ("battery-charging", power, 21, Some(1.)),
        ("battery-charging", power, 41, Some(0.)),
        ("charger-online", power, 41, Some(1.)),
        ("charger-power", power, 20, None),
        ("charger-power", power, 21, Some(60.)),
        ("charger-power", power, 41, Some(18.)),
        ("charger-power", power, 52, None),
        ("battery-power", power, 51, None),
        ("battery-power", power, 52, Some(-36.)),
        ("vram-free", integrated, 0, Some(48.)),
        ("vram-free", discrete, 0, Some(4096.)),
        ("gpu-shared-memory", integrated, 33, Some(1536.)),
        ("gpu-activity", integrated, 33, Some(35.)),
        ("gpu-activity", discrete, 33, None),
        ("gpu-activity", discrete, 34, Some(70.)),
        ("intel-video-encode", discrete, 32, Some(35.)),
        ("intel-video-decode", integrated, 32, Some(35.)),
        ("gpu-memory-clock", integrated, 34, None),
        ("gpu-graphics-clock", discrete, 32, Some(2450.)),
        ("gpu-temperature", discrete, 22, Some(127.4)),
    ] {
        q.sensor = select(key, source);
        q.cursor = sec * 1000;
        let v = log.view(q, &|| false).unwrap();
        assert_eq!(
            v.primary.nearest,
            Some((q.cursor, expected)),
            "{source} {key}"
        );
        if key == "gpu-temperature" {
            assert_eq!(
                draw::graph_range("°C", v.primary.stats.min, v.primary.stats.max),
                (0., 100.)
            );
            assert_eq!(v.primary.stats.max, 127.4);
        }
    }
    q.sensor = select("battery-power", power);
    q.cursor = 21000;
    let mut files = vec![("log.txt", raw)];
    for (name, format) in [
        ("analise-ia.txt", Format::Report),
        ("serie.csv", Format::Csv),
    ] {
        let path = f.0.with_file_name(name);
        log.export(q, format, &path, &|| false).unwrap();
        files.push((name, fs::read(&path).unwrap()));
        fs::remove_file(path).unwrap();
    }
    let report = std::str::from_utf8(&files[1].1).unwrap();
    for row in [
        "battery-discharge\tEnergia / Windows\t0.280\tWh\t58000",
        "battery-charge\tEnergia / Windows\t0.100\tWh\t58000",
        "charger-power\tEnergia / Windows\t0.367\tWh\t29000",
    ] {
        assert!(report.contains(row), "missing {row}");
    }
    let csv = std::str::from_utf8(&files[2].1).unwrap();
    assert_eq!(csv.lines().count(), 62);
    assert_eq!(csv.matches(";-36;").count(), 30);
    assert_eq!(csv.matches(";18;").count(), 20);
    assert_eq!(csv.matches(";0;\"\"").count(), 10);
    assert_eq!(csv.matches(";;\"indisponível\"").count(), 1);
    // Only an explicit test export can retain this example outside the fixture.
    if let Some(dir) = std::env::var_os("ARGOS_TEST_EXPORT_DIR") {
        let dir = Path::new(&dir).join("notebook-simulado");
        fs::create_dir(&dir).unwrap();
        for (name, bytes) in files {
            fs::File::create_new(dir.join(name))
                .unwrap()
                .write_all(&bytes)
                .unwrap();
        }
    }
}

#[test]
fn synthetic_power_zoom_counts_only_the_part_of_each_interval_in_view() {
    let f = Fixture::new();
    let mut file = fs::File::create(&f.0).unwrap();
    writeln!(file, "# ARGOS test | Simulação de energia").unwrap();
    for sec in 0..=2 {
        for (key, watts) in [
            ("battery-charge", 36),
            ("battery-discharge", 24),
            ("charger-power", 72),
        ] {
            writeln!(
                file,
                "12:00:0{sec}.000\t{}\tsensor\t{key}\tTeste\t{watts}\tW",
                sec * 1000
            )
            .unwrap();
        }
    }
    writeln!(file, "# Fim | lotes perdidos: 0").unwrap();
    drop(file);
    let mut log = f.log();
    let mut q = log.info.initial();
    q.from = 500;
    let out = f.0.with_file_name("energia.txt");
    log.export(q, Format::Report, &out, &|| false).unwrap();
    let report = fs::read_to_string(&out).unwrap();
    fs::remove_file(out).unwrap();
    let volumes = report
        .lines()
        .filter(|s| s.starts_with("# volume\t"))
        .collect::<Vec<_>>();
    for (key, wh) in [
        ("battery-charge", "0.015"),
        ("battery-discharge", "0.010"),
        ("charger-power", "0.030"),
    ] {
        let expected = format!("# volume\t{key}\tTeste\t{wh}\tWh\t1500\t100.00");
        assert!(
            volumes.contains(&expected.as_str()),
            "expected {expected}, got {volumes:?}"
        );
    }
}

#[test]
fn clipped_rates_use_only_overlap_and_never_leak_later_samples_or_events() {
    let f = Fixture::new();
    fs::write(
        &f.0,
        concat!(
            "# ARGOS test | RC12\n",
            "12:00:00.000\t0\tsensor\tbattery-discharge\tBAT\t36\tW\t1000,2000,3000\n",
            "12:00:00.000\t0\tsensor\tnetwork-download\tNIC\t8\tMbps\t1000,2000,3000\n",
            "12:00:00.000\t0\tsensor\tstorage-read\tC\t2\tMiB/s\t1000,2000,3000\n",
            "12:00:01.600\t1600\tabriu\t14\tlater.exe\n",
            "12:00:01.700\t1700\tsensor\tgpu-temperature\tGPU\t122\t°C\n",
            "# Fim | lotes perdidos: 0\n"
        ),
    )
    .unwrap();
    let mut log = f.log();
    let mut q = log.info.initial();
    q.sensor = log
        .info
        .sensors
        .iter()
        .position(|s| s.key == "battery-discharge")
        .unwrap();
    let out = f.0.with_file_name("bounds.txt");
    for (from, to) in [(0, 3000), (500, 2000), (0, 1500), (500, 1500), (100, 900)] {
        q.from = from;
        q.to = to;
        q.cursor = to;
        let span = to - from;
        log.export(q, Format::Report, &out, &|| false).unwrap();
        let report = fs::read_to_string(&out).unwrap();
        fs::remove_file(&out).unwrap();
        for (key, source, rate, unit) in [
            ("battery-discharge", "BAT", 0.01, "Wh"),
            ("network-download", "NIC", 1., "MB"),
            ("storage-read", "C", 2., "MiB"),
        ] {
            let expected = format!(
                "# volume\t{key}\t{source}\t{:.3}\t{unit}\t{span}\t100.00",
                rate * span as f64 / 1000.
            );
            assert!(report.contains(&expected), "{expected}");
        }
        if to < 1600 {
            assert!(!report.contains("later.exe"));
            assert!(!report.contains("# série\tgpu-temperature"));
        }
        log.export(q, Format::Csv, &out, &|| false).unwrap();
        let csv = fs::read_to_string(&out).unwrap();
        fs::remove_file(&out).unwrap();
        assert_eq!(
            csv.lines().count(),
            1 + (0..=3)
                .filter(|s| (from..=to).contains(&(s * 1000u64)))
                .count()
        );
    }
}

#[test]
fn clipped_rates_cannot_bridge_missing_samples_queue_loss_or_a_sleep_gap() {
    let f = Fixture::new();
    for missing in [
        "12:00:01.700\t1700\tsensor\tbattery-charge\tBAT\tindisponível\tW\n",
        "# Fila cheia. 1 lotes perdidos.\n",
        "",
    ] {
        let end = if missing.is_empty() { 6100 } else { 2000 };
        fs::write(&f.0,format!("# ARGOS test | RC12\n12:00:00.000\t0\tsensor\tbattery-charge\tBAT\t36\tW\t1000\n{missing}12:00:02.000\t{end}\tsensor\tbattery-charge\tBAT\t36\tW\n")).unwrap();
        let mut log = f.log();
        let mut q = log.info.initial();
        q.to = 1500;
        q.cursor = 1000;
        let out = f.0.with_file_name("gap.txt");
        log.export(q, Format::Report, &out, &|| false).unwrap();
        let text = fs::read_to_string(&out).unwrap();
        fs::remove_file(out).unwrap();
        assert!(text.contains("# volume\tbattery-charge\tBAT\t0.010\tWh\t1000\t66.67"));
    }
}

#[test]
fn battery_flows_keep_signs_and_only_meter_intervals_with_measurements() {
    let f = Fixture::new();
    fs::write(
        &f.0,
        concat!(
            "# ARGOS test | Energia\n",
            "12:00:00.000\t0\tsensor\tbattery-discharge\tBAT\t36\tW\n",
            "12:00:00.000\t0\tsensor\tbattery-power\tBAT\t-36\tW\n",
            "12:00:01.000\t1000\tsensor\tbattery-discharge\tBAT\t36\tW\n",
            "12:00:02.000\t2000\tsensor\tbattery-discharge\tBAT\tindisponível\tW\n",
            "12:00:03.000\t3000\tsensor\tbattery-discharge\tBAT\t36\tW\n",
            "12:00:09.000\t9000\tsensor\tbattery-discharge\tBAT\t36\tW\n",
            "12:00:09.000\t9000\tsensor\tcharger-power\tHID\t72\tW\n",
            "12:00:10.000\t10000\tsensor\tcharger-power\tHID\t72\tW\n",
            "# Fim | lotes perdidos: 0\n"
        ),
    )
    .unwrap();
    let mut log = f.log();
    let out = f.0.with_file_name("power.txt");
    log.export(log.info.initial(), Format::Report, &out, &|| false)
        .unwrap();
    let report = fs::read_to_string(&out).unwrap();
    fs::remove_file(out).unwrap();
    assert!(report.contains("# volume\tbattery-discharge\tBAT\t0.010\tWh\t1000"));
    assert!(report.contains("# volume\tcharger-power\tHID\t0.020\tWh\t1000"));
    assert!(!report.contains("# volume\tbattery-power"));
    assert!(
        report
            .lines()
            .any(|l| l.starts_with("# série\tbattery-power") && l.contains("-36"))
    );
}

#[test]
fn temperature_graph_is_fixed_without_changing_cursor_statistics_or_exports() {
    let f = Fixture::new();
    fs::write(
        &f.0,
        concat!(
            "# ARGOS test | RC10\n",
            "12:00:00.000\t0\tsensor\tgpu-temperature\tGPU\t63\t°C\n",
            "12:00:00.100\t100\tsensor\tgpu-temperature\tGPU\t477\t°C\t268\n",
            "12:00:00.500\t500\tsensor\tgpu-temperature\tGPU\t-3\t°C\n",
            "# Fim | lotes perdidos: 0\n"
        ),
    )
    .unwrap();
    let mut log = f.log();
    let mut q = log.info.initial();
    q.cursor = 368;
    let v = log.view(q, &|| false).unwrap();
    assert_eq!(v.primary.nearest, Some((368, Some(477.))));
    assert_eq!(
        (
            v.primary.stats.count,
            v.primary.stats.min,
            v.primary.stats.max
        ),
        (4, -3., 477.)
    );
    assert_eq!(
        draw::graph_range(
            &q.series(&log.info).unit,
            v.primary.stats.min,
            v.primary.stats.max
        ),
        (0., 100.)
    );
    assert_eq!(draw::graph_range(" °C", 63., 63.), (0., 100.));
    assert_ne!(draw::graph_range("W", 63., 63.), (0., 100.));
    let out = f.0.with_file_name("temperature.csv");
    log.export(q, Format::Csv, &out, &|| false).unwrap();
    let csv = fs::read_to_string(&out).unwrap();
    fs::remove_file(out).unwrap();
    assert_eq!(csv.matches(";477;").count(), 2);
    assert!(csv.contains(";-3;"));
}

#[test]
fn rc9_numeric_runs_keep_zoomed_samples_and_csv_times() {
    let f = Fixture::new();
    fs::write(
        &f.0,
        concat!(
            "# ARGOS test | RC9\n",
            "23:59:59.900\t0\tsensor\tcpu-usage\tSistema\t12.5\t%\t200,419,605\n",
            "00:00:00.710\t810\tsensor\tcpu-usage\tSistema\t0\t%\n"
        ),
    )
    .unwrap();
    let mut log = f.log();
    let mut q = log.info.initial();
    let v = log.view(q, &|| false).unwrap();
    assert_eq!((v.primary.stats.count, v.primary.stats.mean), (5, 10.));
    q.from = 205;
    q.to = 605;
    q.cursor = 420;
    let v = log.view(q, &|| false).unwrap();
    assert_eq!(v.primary.nearest, Some((419, Some(12.5))));
    assert_eq!((v.primary.stats.count, v.primary.stats.mean), (2, 12.5));
    let out = f.0.with_file_name("rc9.csv");
    log.export(q, Format::Csv, &out, &|| false).unwrap();
    let csv = fs::read_to_string(&out).unwrap();
    fs::remove_file(out).unwrap();
    assert!(csv.contains("\"00:00:00.319\";419;") && csv.contains("\"00:00:00.505\";605;"));
    assert_eq!(csv.lines().count(), 3);
}

#[test]
fn rc9_recovery_keeps_pid_boundaries_and_old_logs_never_assume_a_lock() {
    let f = Fixture::new();
    fs::write(&f.0, concat!(
        "# ARGOS test | RC9\n",
        "# ambiente\tARGOS\tPID\t11\n",
        "10:00:00.000\t0\tapps\t1\n",
        "10:00:00.000\t0\tpresente\t11\targos.exe\n",
        "10:00:00.000\t0\tapp\t11\targos.exe\t1\t40\t-\t-\t.\t.\n",
        "10:00:00.000\t0\ttop\tapps-ram\targos.exe\t40\tMiB\n",
        "10:00:00.100\t100\tsensor\tpresent-fps\tPID 7\tindisponível · StartTraceW · Win32 5\tFPS\n",
        "10:00:00.200\t200\tsensor\tpresent-fps\tPID 8\tpendente · Aguardando o primeiro quadro DirectX\tFPS\t5000,10000,10100\n",
        "10:00:10.400\t10400\tsensor\tpresent-fps\tPID 8\tpendente · Sessão do Windows bloqueada\tFPS\n",
        "10:00:12.000\t12000\tsensor\tpresent-fps\tPID 9\t81\tFPS\n",
        "10:00:13.000\t13000\tsensor\tgame-server-latency\tPID 7\tindisponível · descoberta de ping · ETW · StartTraceW · Win32 5\tms\n",
        "10:00:14.000\t14000\tsensor\tgame-server-latency\tPID 8\tpendente\tms\n",
        "10:02:01.000\t121000\tapps\t1\n",
        "10:02:01.000\t121000\tapp\t11\targos.exe\t1\t43\t-\t-\t.\t.\n",
        "10:02:01.000\t121000\ttop\tapps-ram\targos.exe\t43\tMiB\n",
        "# Fim | lotes perdidos: 0\n"
    )).unwrap();
    let mut log = f.log();
    let out = f.0.with_file_name("rc9.txt");
    log.export(log.info.initial(), Format::Report, &out, &|| false)
        .unwrap();
    let report = fs::read_to_string(&out).unwrap();
    fs::remove_file(out).unwrap();
    for expected in [
        "# estado_fps\tPID 8\t0\t2\t0\t0\t0\t0\t2\t1",
        "# FPS no recorte | origens com medição 1/3 | leituras válidas 1 | pendências ou pausas 5 | observações com erro 1",
        "# recuperação_ETW\tFPS\t100\tPID 7\t100\tPID 7\t200\tPID 8\t12000\tPID 9",
        "# recuperação_ETW\tping\t13000\tPID 7\t13000\tPID 7\t14000\tPID 8\t-\t-",
        "# memória_argos\t11\t40.00\t43.00\t+3.00\t1\t1",
    ] {
        assert!(report.contains(expected), "ausente {expected}");
    }
}

#[test]
fn compressed_gaps_recover_exact_times_across_midnight_and_a_zoom_boundary() {
    let f = Fixture::new();
    fs::write(
        &f.0,
        concat!(
            "# ARGOS test | RC3\n",
            "23:59:59.900\t0\tsensor\tpresent-fps\tTeste\tpendente\tFPS\t200,419,605\n",
            "00:00:00.710\t810\tsensor\tpresent-fps\tTeste\t0\tFPS\n",
            "00:00:00.900\t1000\tsensor\tpresent-fps\tTeste\tindisponível\tFPS\t212\n"
        ),
    )
    .unwrap();
    let mut log = f.log();
    assert_eq!(log.info.end, 1212);
    let mut q = log.info.initial();
    let v = log.view(q, &|| false).unwrap();
    assert_eq!(
        (
            v.primary.stats.count,
            v.primary.stats.missing,
            v.primary.stats.mean
        ),
        (1, 6, 0.)
    );
    q.from = 300;
    q.to = 610;
    q.cursor = 410;
    let v = log.view(q, &|| false).unwrap();
    assert_eq!(v.primary.nearest, Some((419, None)));
    assert_eq!((v.primary.stats.count, v.primary.stats.missing), (0, 2));
    let out = f.0.with_file_name("out.csv");
    log.export(q, Format::Csv, &out, &|| false).unwrap();
    let csv = fs::read_to_string(&out).unwrap();
    fs::remove_file(&out).unwrap();
    assert_eq!(csv.lines().count(), 3);
    assert!(csv.contains("\"00:00:00.319\";419;") && csv.contains("\"00:00:00.505\";605;"));
}

#[test]
fn per_adapter_replay_tracks_changes_and_reports_omit_optional_details() {
    let f = Fixture::new();
    fs::write(&f.0, concat!(
        "# ARGOS test | RC3\n",
        "# ambiente\tGPU\t0000000000000001\tGPU A\tdriver=1\n",
        "00:00:00.000\t0\tapps\t1\n",
        "00:00:00.000\t0\tabriu\t7\ta.exe\t2\tparent.exe\t2026-01-01T00:00:00Z\tService1\tprivatepath\t--headless\n",
        "00:00:00.000\t0\tapp\t7\ta.exe\t4\t16\t-\t10\t.\t.\t0000000000000001/0=8,0000000000000002/0=2\n",
        "00:00:00.000\t0\ttop\tapps-vram\ta.exe\t10\tMiB\n",
        "00:00:00.200\t200\tapps\t1\n",
        "00:00:00.200\t200\tserviços\t7\ta.exe\tService2\n",
        "00:00:00.200\t200\tapp\t7\ta.exe\t5\t16\t-\t10\t.\t.\t.\n",
        "00:00:00.200\t200\ttop\tapps-vram\ta.exe\t10\tMiB\n",
        "00:00:00.400\t400\tapps\t1\n",
        "00:00:00.400\t400\tapp\t7\ta.exe\t5\t16\t-\t10\t.\t.\t0000000000000001/0=5,0000000000000002/0=5\n",
        "00:00:00.400\t400\ttop\tapps-vram\ta.exe\t10\tMiB\n",
        "00:00:00.600\t600\tapps\t1\n",
        "00:00:00.600\t600\tapp\t7\ta.exe\t5\t16\t-\t-\t.\t.\t-\n",
        "00:00:00.600\t600\ttop\tapps-vram\t\t0\tMiB\n",
        "# Fim | lotes perdidos: 0\n"
    )).unwrap();
    let mut log = f.log();
    assert_eq!((log.info.devices.len(), log.info.warnings), (2, 0));
    let mut q = Query {
        from: 100,
        to: 600,
        cursor: 200,
        app: Some(0),
        sensor: 6,
    };
    assert!(q.series(&log.info).key.contains("GPU A"));
    let v = log.view(q, &|| false).unwrap();
    assert_eq!(
        (
            v.primary.stats.count,
            v.primary.stats.missing,
            v.primary.stats.mean
        ),
        (2, 1, 6.5)
    );
    assert_eq!(v.primary.nearest, Some((200, Some(8.))));
    assert!(v.context.contains("parent.exe") && v.context.contains("Service2"));
    q.sensor = 7;
    assert_eq!(
        log.view(q, &|| false).unwrap().primary.nearest,
        Some((200, Some(2.)))
    );
    q.from = 0;
    let out = f.0.with_file_name("test.txt");
    log.export(q, Format::Report, &out, &|| false).unwrap();
    let text = fs::read_to_string(&out).unwrap();
    fs::remove_file(&out).unwrap();
    assert!(text.contains("# ambiente\tGPU") && text.contains("Service2"));
    assert!(text.contains("evento\t0\tabriu\t7\ta.exe\t2\tparent.exe"));
    assert!(!text.contains("privatepath") && !text.contains("--headless"));
}

#[test]
fn invalid_runs_bad_timestamps_and_incomplete_utf8_cannot_fabricate_samples() {
    let f = Fixture::new();
    let good = "# ARGOS test | RC12\n12:00:00.000\t0\tsensor\tcpu-usage\tCPU\t7\t%\n";
    for tail in [
        "20,10".into(),
        "1,,2".into(),
        "315576000000".into(),
        "18446744073709551615".into(),
        vec!["1"; 64].join(","),
        "1".repeat(16384),
    ] {
        fs::write(
            &f.0,
            format!("{good}12:00:01.000\t1000\tsensor\tcpu-usage\tCPU\t9\t%\t{tail}\n"),
        )
        .unwrap();
        assert!(
            matches!(Log::open(&f.0,&||false),Err(e) if e.kind()==std::io::ErrorKind::InvalidData)
        );
    }
    let mut bytes = format!("{good}24:61:10.000\t5000\tsensor\tcpu-usage\tCPU\t19\t%\n12:00:01.000\t1000\tsensor\tcpu-usage\tCPU\t8\t").into_bytes();
    bytes.push(0xc3);
    fs::write(&f.0, &bytes).unwrap();
    let mut log = f.log();
    assert_eq!(
        (log.info.end, log.info.warnings, log.info.lost),
        (0, 1, None)
    );
    let q = log.info.initial();
    let stats = log.view(q, &|| false).unwrap().primary.stats;
    assert_eq!((stats.count, stats.max), (1, 7.));
    bytes.push(b'\n');
    fs::write(&f.0, &bytes).unwrap();
    assert!(matches!(Log::open(&f.0,&||false),Err(e) if e.kind()==std::io::ErrorKind::InvalidData));
}

#[test]
fn partial_tail_midnight_and_out_of_order_blocks() {
    let f = Fixture::new();
    let mut data = f.log();
    let info = data.info.clone();
    assert_eq!(info.end, 300);
    assert_eq!(info.lost, None);
    assert_eq!(info.time(100), "00:00:00.000");
    let mut q = info.initial();
    let v = data.view(q, &|| false).unwrap();
    assert_eq!(
        (
            v.primary.stats.count,
            v.primary.stats.missing,
            v.primary.stats.mean
        ),
        (2, 1, 6.25)
    );
    assert_eq!(v.primary.stats.low_ms, 0);
    assert_eq!(v.primary.stats.high_ms, 10);
    assert_eq!(v.events.len(), 2);
    q.zoom(info.end, 0, 12);
    let stats = data.view(q, &|| false).unwrap().primary.stats;
    assert_eq!((stats.count, stats.min, stats.max), (2, 0., 12.5));
    assert!(Log::open(&f.0, &|| true).is_err());
}

#[test]
fn replay_only_counts_real_resource_ticks_and_resets_reused_pid() {
    let f = Fixture::new();
    let mut log = f.log();
    let mut q = Query {
        from: 90,
        to: 160,
        cursor: 100,
        app: Some(0),
        sensor: 0,
    };
    let v = log.view(q, &|| false).unwrap();
    assert_eq!(v.ranks[5].leaders, ["sem permissão"]);
    assert_eq!(v.primary.nearest, Some((100, Some(4.))));
    assert_eq!(
        (
            v.primary.stats.count,
            v.primary.stats.missing,
            v.primary.stats.mean
        ),
        (2, 1, 2.)
    );
    q.sensor = 4;
    let s = log.view(q, &|| false).unwrap().primary.stats;
    assert_eq!((s.count, s.max, s.missing), (1, 8., 1));
    q.sensor = 5;
    let s = log.view(q, &|| false).unwrap().primary.stats;
    assert_eq!((s.count, s.missing), (0, 1));
}

#[test]
fn report_and_csv_describe_the_range_and_protect_existing_files() {
    let f = Fixture::new();
    let mut log = f.log();
    let q = log.info.initial();
    let out = f.0.with_file_name("test.txt");
    assert!(log.export(q, Format::Report, &f.0, &|| false).is_err());
    log.export(q, Format::Report, &out, &|| false).unwrap();
    let text = fs::read_to_string(&out).unwrap();
    assert!(
        text.contains("12.5\t10")
            && text.contains("sem permissão")
            && text.contains("Parcial")
            && text.contains("2\t1\t0\t0\t6.250000")
    );
    assert!(text.contains("últimos rankings") && text.contains("fechou\t7\ttest.exe"));
    fs::remove_file(&out).unwrap();
    log.export(q, Format::Csv, &out, &|| false).unwrap();
    let csv = fs::read_to_string(&out).unwrap();
    assert!(csv.starts_with("\u{feff}hora;ms;"));
    assert!(csv.contains(";12,5;") && csv.contains(";;\"indisponível\""));
    assert_eq!(csv.lines().count(), 4);
    fs::remove_file(&out).unwrap();
    assert!(log.export(q, Format::Csv, &out, &|| true).is_err());
    assert!(!out.exists());
}

#[test]
fn reader_observes_complete_lines_in_an_active_session_without_stopping_it() {
    use crate::recording::{Batch, Metric, Options, Session};
    let root = std::env::temp_dir().join(format!("argos-open-test-{}", std::process::id()));
    let mut session = Session::start(
        &root,
        Options {
            interval_ms: 100,
            ..Default::default()
        },
    )
    .unwrap();
    let path = session.directory.join("log.txt");
    let send = |value| {
        session.producer.send(Batch::Sensors(vec![Metric {
            detail: None,
            at: Instant::now(),
            key: "cpu-usage",
            unit: "%",
            source: Arc::from("Sistema"),
            reading: Reading::Value(value),
        }]))
    };
    send(40.);
    let start = Instant::now();
    let mut partial = loop {
        if let Ok(log) = Log::open(&path, &|| false) {
            break log;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(40));
    };
    assert!(partial.info.lost.is_none());
    assert!(!session.finished());
    send(80.);
    session.stop().unwrap();
    assert_eq!(
        partial
            .view(partial.info.initial(), &|| false)
            .unwrap()
            .primary
            .stats
            .count,
        1
    );
    let mut complete = Log::open(&path, &|| false).unwrap();
    assert_eq!(complete.info.lost, Some(0));
    let s = complete
        .view(complete.info.initial(), &|| false)
        .unwrap()
        .primary
        .stats;
    assert_eq!((s.count, s.min, s.mean, s.max), (2, 40., 60., 80.));
    drop((partial, complete));
    fs::remove_file(path).unwrap();
    fs::remove_file(session.directory.join("timeline.txt")).unwrap();
    fs::remove_dir(&session.directory).unwrap();
    let _ = fs::remove_dir(root);
}

#[test]
fn controls_timeline_and_chart_fit_the_same_layout_at_each_dpi() {
    for dpi in [80, 96, 120, 144, 168, 192, 240] {
        let p = |v| scale(v, dpi);
        for (w, h) in [(840, 540), (1164, 721), (1510, 916)] {
            let g = Geometry::new(area(0, 0, p(w), p(h)), dpi);
            for (i, r) in g.controls.iter().enumerate() {
                assert!(r.left >= 0 && r.right <= p(w) && width(*r) > 0 && height(*r) > 0);
                assert!(r.top >= 0 && r.bottom <= p(h) - p(34));
                for other in &g.controls[..i] {
                    assert!(
                        r.right <= other.left
                            || r.left >= other.right
                            || r.bottom <= other.top
                            || r.top >= other.bottom
                    );
                }
            }
            assert!(g.rows >= 5 && g.list.bottom < g.controls[CSV - 1].top);
            assert!(g.list.right < g.split && g.graph.left > g.split);
            assert!(height(g.graph) >= p(80) && g.graph.top > g.controls[ALL - 1].bottom);
            assert!(g.graph.bottom < g.rank_y && g.rank_y + 6 * g.rank_height <= p(h - 34));
        }
    }
}

#[test]
fn native_viewer_opens_a_log_and_releases_its_state() {
    let _desktop = TEST_DESKTOP.lock().unwrap_or_else(|e| e.into_inner());
    let fixture = Fixture::new();
    let hwnd = create(Theme::Dark, None).unwrap();
    let cell = ACTIVE.with_borrow(Clone::clone).unwrap();
    cell.borrow_mut().send(Task::Open(fixture.0.clone()));
    let wait = || {
        let start = Instant::now();
        while cell.borrow().view.is_none() && start.elapsed() < Duration::from_secs(5) {
            cell.borrow_mut().poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(cell.borrow().view.is_some(), "{}", cell.borrow().message);
    };
    wait();
    unsafe {
        assert_eq!(SendDlgItemMessageW(hwnd, APP as i32, CB_GETCOUNT, 0, 0), 2);
        SendDlgItemMessageW(hwnd, APP as i32, CB_SETCURSEL, 1, 0);
        SendMessageW(hwnd, WM_COMMAND, (CBN_SELCHANGE as usize) << 16 | APP, 0);
        wait();
        assert_eq!(cell.borrow().q.app, Some(0));
        assert_eq!(
            SendDlgItemMessageW(hwnd, SENSOR as i32, CB_GETCOUNT, 0, 0),
            6
        );
        SendMessageW(hwnd, WM_COMMAND, MORE, 0);
        wait();
        assert_eq!(cell.borrow().q.from, 150);
        let dc = GetDC(hwnd);
        assert!(!dc.is_null());
        let mut surface = Surface::default();
        let bounds = client(hwnd);
        let target = surface.target(dc, width(bounds), height(bounds)).unwrap();
        let query = cell.borrow().q;
        let g = Geometry::new(bounds, cell.borrow().dpi);
        for theme in [Theme::Dark, Theme::Light, Theme::Dark] {
            sync_theme(theme);
            let palette = skin::Colors::new(theme);
            assert_eq!(cell.borrow().q, query);
            cell.borrow_mut().paint(target);
            assert_eq!(GetPixel(target, 2, 2), palette.background);
            assert_eq!(GetPixel(target, g.split, 2), palette.menu.border);
            for id in [APP, SENSOR, CSV, OPEN] {
                let control = GetDlgItem(hwnd, id as i32);
                let save = SaveDC(target);
                SendMessageW(
                    control,
                    WM_PRINTCLIENT,
                    target as WPARAM,
                    PRF_CLIENT as LPARAM,
                );
                assert_eq!(
                    GetPixel(target, width(client(control)) / 2, 4),
                    palette.field
                );
                RestoreDC(target, save);
            }
        }
        let rank_pt = ((g.rank_y + 1) as LPARAM) << 16 | (g.controls[APP - 1].left + 2) as LPARAM;
        SendMessageW(hwnd, WM_MOUSEMOVE, 0, rank_pt);
        assert!(matches!(cell.borrow().hovered, Some(Hover::Rank(0))));
        SendMessageW(hwnd, windows_sys::Win32::UI::Controls::WM_MOUSELEAVE, 0, 0);
        assert!(cell.borrow().hovered.is_none());
        SendMessageW(hwnd, WM_COMMAND, ALL, 0);
        wait();
        let first = cell.borrow().view.as_ref().unwrap().events[0].ms;
        let event_pt = ((g.list.top + 1) as LPARAM) << 16 | (g.list.left + 2) as LPARAM;
        SendMessageW(hwnd, WM_LBUTTONDOWN, 0, event_pt);
        wait();
        assert_eq!(cell.borrow().q.cursor, first);
        assert!(!cell.borrow().buffer.bitmap.is_null());
        ReleaseDC(hwnd, dc);
        SendMessageW(hwnd, WM_CLOSE, 0, 0);
        assert_eq!(IsWindow(hwnd), 0);
    }
    assert!(HANDLE.get().is_null() && ACTIVE.with_borrow(Option::is_none));
    assert_eq!(Rc::strong_count(&cell), 1);
}

#[test]
#[ignore = "read-only performance check on a supplied session"]
fn analyze_local_sample() {
    let path = PathBuf::from(std::env::var_os("ARGOS_SAMPLE_LOG").unwrap());
    let start = Instant::now();
    let mut log = Log::open(&path, &|| false).unwrap();
    let indexed = start.elapsed();
    let c = log.info.clone();
    let mut q = c.initial();
    // Replay the exact cursor from an existing report, including the six rankings.
    if let Ok(cursor) = std::env::var("ARGOS_SAMPLE_CURSOR") {
        q.cursor = cursor.parse::<u64>().unwrap().min(c.end);
    }
    let whole = log.view(q, &|| false).unwrap();
    let duration = start.elapsed() - indexed;
    println!(
        "Index {indexed:?}, whole session {duration:?}, {} ms, {} series, {} PIDs, {} events, {} valid, {} missing, {} warnings, lost {:?}",
        c.end,
        c.sensors.len(),
        c.apps.len(),
        whole.events.len(),
        whole.primary.stats.count,
        whole.primary.stats.missing,
        c.warnings,
        c.lost
    );
    assert_eq!(c.warnings, 0);
    if let Some(output) = std::env::var_os("ARGOS_SAMPLE_REPORT") {
        log.export(q, Format::Report, Path::new(&output), &|| false)
            .unwrap();
    }
    if let Some(output) = std::env::var_os("ARGOS_SAMPLE_CSV") {
        log.export(q, Format::Csv, Path::new(&output), &|| false)
            .unwrap();
    }
    if let Some(pid) = std::env::var("ARGOS_SAMPLE_PID")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
    {
        q.app = Some(c.apps.iter().position(|(_, id)| *id == pid).unwrap());
        q.zoom(c.end, q.cursor, 5000);
        q.sensor = 0;
        let subset = log.view(q, &|| false).unwrap();
        println!(
            "Filtered CPU sample {:?}, mean {:.4}, max {:.4}, leaders {:?}, network {:?}",
            subset.primary.nearest,
            subset.primary.stats.mean,
            subset.primary.stats.max,
            subset.ranks[0],
            subset.ranks[5]
        );
        q.sensor = 1;
        println!(
            "Filtered RAM sample {:?}",
            log.view(q, &|| false).unwrap().primary.nearest
        );
    }
}

fn comparison_fixture() -> Fixture {
    let f = Fixture::new();
    fs::write(
        &f.0,
        concat!(
            "# ARGOS test | 2026-01-01_10-00-00-000 | teste\n",
            "10:00:00.001\t1\tsensor\tcpu-usage\tSistema\t11\t%\n",
            "10:00:00.125\t125\tsensor\tgpu-activity\tNVIDIA\t37\t%\n",
            "10:00:00.127\t127\tsensor\tgpu-activity\tAMD\t16\t%\n",
            "10:00:00.132\t132\tsensor\tcpu-usage\tSistema\t53\t%\n",
            "10:00:00.136\t136\tsensor\tnetwork-upload\tRede\t24\tMbps\n",
            "10:00:00.138\t138\tsensor\tstorage-read\tD:\t400\tMiB/s\n",
            "10:00:00.147\t147\tsensor\tgpu-temperature\tNVIDIA\t112\t°C\n",
            "10:00:00.184\t184\tsensor\tgpu-activity\tNVIDIA\tindisponível\t%\n",
            "10:00:00.221\t221\tsensor\tgpu-activity\tNVIDIA\t84\t%\n",
            "10:00:00.322\t322\tsensor\tcpu-usage\tSistema\t98\t%\n"
        ),
    )
    .unwrap();
    f
}

#[test]
fn comparison_matches_actual_time_sources_missing_samples_and_raw_csv() {
    let f = comparison_fixture();
    let mut log = f.log();
    let c = log.info.clone();
    let mut q = c.initial();
    let gpu = c
        .sensors
        .iter()
        .position(|s| s.key == "gpu-activity" && s.source == "NVIDIA")
        .unwrap();
    let temp = c.sensors.iter().position(|s| s.unit == "°C").unwrap();
    q.from = 100;
    q.to = 230;
    q.cursor = 128;
    let v = log
        .compare(q, &[q.sensor, gpu, gpu, usize::MAX, temp], &|| false)
        .unwrap();
    assert_eq!(v.extra.len(), 2);
    assert_eq!(v.primary.stats.count, 1);
    assert_eq!(v.primary.nearest, Some((132, Some(53.))));
    let g = &v.extra[0].1;
    assert_eq!(g.nearest, Some((125, Some(37.))));
    assert_eq!(
        (g.stats.count, g.stats.missing, g.stats.min, g.stats.max),
        (2, 1, 37., 84.)
    );
    assert_eq!(v.extra[1].1.stats.max, 112.);
    assert_eq!(g.bins.iter().map(|s| s.missing).sum::<u64>(), 1);
    q.cursor = 184;
    assert_eq!(
        log.compare(q, &[gpu], &|| false).unwrap().extra[0]
            .1
            .nearest,
        Some((184, None))
    );
    assert!(log.compare(q, &[gpu], &|| true).is_err());
    q.sensor = c
        .sensors
        .iter()
        .position(|s| s.key == "network-upload")
        .unwrap();
    let csv = f.0.with_extension("csv");
    log.export(q, Format::Csv, &csv, &|| false).unwrap();
    let content = fs::read_to_string(csv).unwrap();
    assert!(
        content.contains("Mbps") && content.contains("24") && !content.contains("gpu-activity")
    );
}

#[test]
fn comparison_legend_click_does_not_rescan_and_reload_remaps_sensors() {
    let _desktop = TEST_DESKTOP.lock().unwrap_or_else(|e| e.into_inner());
    let f = comparison_fixture();
    let hwnd = create(Theme::Dark, None).unwrap();
    let cell = ACTIVE.with_borrow(Clone::clone).unwrap();
    let wait = || {
        let start = Instant::now();
        while cell.borrow().view.is_none() || cell.borrow().loading {
            cell.borrow_mut().poll();
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "{}",
                cell.borrow().message
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    cell.borrow_mut().send(Task::Open(f.0.clone()));
    wait();
    let c = cell.borrow().info.clone().unwrap();
    let pos = |key: &str| c.sensors.iter().position(|s| s.key == key).unwrap();
    {
        let mut v = cell.borrow_mut();
        v.extra = vec![
            pos("gpu-activity"),
            pos("network-upload"),
            pos("storage-read"),
        ];
        v.refresh();
    }
    wait();
    let (r, rev) = {
        let v = cell.borrow();
        assert!(v.mb);
        let g = v.geometry(client(hwnd));
        (
            overlay::legend_rect(&g, v.dpi, 4, 2),
            v.worker.revision.load(Ordering::Relaxed),
        )
    };
    let xy = ((r.top + 1) as LPARAM) << 16 | (r.left + 1) as LPARAM;
    unsafe {
        SendMessageW(hwnd, WM_LBUTTONDOWN, 0, xy);
    }
    assert_eq!(cell.borrow().hidden, 4);
    assert_eq!(cell.borrow().worker.revision.load(Ordering::Relaxed), rev);
    unsafe {
        SendMessageW(hwnd, WM_LBUTTONDOWN, 0, xy);
    }
    assert_eq!(cell.borrow().hidden, 0);
    let mut file = fs::OpenOptions::new().append(true).open(&f.0).unwrap();
    writeln!(
        file,
        "10:00:00.401\t401\tsensor\tstorage-activity\tC:\t1\t%"
    )
    .unwrap();
    drop(file);
    unsafe {
        SendMessageW(hwnd, WM_COMMAND, RELOAD, 0);
    }
    wait();
    {
        let v = cell.borrow();
        assert_eq!(v.q.to, 401);
        assert_eq!(v.extra.len(), 3);
        assert_eq!(
            v.info.as_ref().unwrap().sensors[v.extra[2]].key,
            "storage-read"
        );
    }
    unsafe {
        SendMessageW(hwnd, WM_CLOSE, 0, 0);
    }
}
