// ENGMODEL-OWNER-UNIT: FU-SDK-HXUPDATE
//! What can be known before the first run of a sweep: whether the record at its end would refuse it whatever
//! the cuts show. A sweep takes days, so a mistake in its configuration must not show at its end
//! (`PROTOCOL.md` §4; the boot check of the image that starts: spec 02 §4).

use super::*;

/// Options of `run` that model the unit; the simulator names each of them in its `run-config:` line.
const UNIT_OPTIONS: [&str; 14] = [
    "--chip-restarts",
    "--reset-loses",
    "--reset-rules",
    "--host-word",
    "--loader",
    "--ram-at-power-on",
    "--boot-overwrites",
    "--unclocked",
    "--chip-timing",
    "--emmc-fails-in",
    "--usb-refuse-flush",
    "--lockup",
    "--sdram-size",
    "--emmc-addressing",
];

/// How long the trial run lasts, in simulated seconds: the loader has started its image.
const TRIAL_S: &str = "0.1";

/// The simulator's line at the end of a run that nothing broke off; the time follows.
const RAN_TO_ITS_END: &str = "stopped at ";

/// `run-args` hold options of [`UNIT_OPTIONS`] only, each with its value. One that the simulator does not
/// name in its log would change the unit without a trace in the evidence.
// TRLC-LINKS: REQ-SDK-555, REQ-SDK-558
pub(super) fn unit_options_only(run_args: &[String]) -> Result<(), String> {
    let mut words = run_args.iter();
    while let Some(w) = words.next() {
        let (option, value) = match w.split_once('=') {
            Some((o, v)) => (o, Some(v)),
            None => (w.as_str(), words.next().map(String::as_str)),
        };
        if !UNIT_OPTIONS.contains(&option) {
            return Err(format!(
                "run-args: {option} is not an option for the unit that a sweep records; known: {}",
                UNIT_OPTIONS.join(" ")
            ));
        }
        if value.is_none_or(|v| v.is_empty() || v.starts_with("--")) {
            return Err(format!("run-args: {option} has no value"));
        }
    }
    Ok(())
}

/// The packages of a sweep `job` of `pkg` are those that `attest-sweep` takes for it, with the known-sites
/// file `known`; `ours`: the image of ours that did the update or started its writer. A `trial` may write a
/// package that is no way home.
// TRLC-LINKS: REQ-SDK-527, REQ-SDK-558
pub(super) fn packages(
    (job, pkg): (&Job, &Package),
    ours: Option<&Package>,
    (known, trial): (&Known, bool),
) -> Result<(), String> {
    let Some(ours) = ours else {
        return Ok(());
    };
    if matches!(job, Job::Plain | Job::ByMaker) && !trial {
        gate::leads_home(pkg, known)?;
    }
    let image = record0(ours).ok_or("rescue = has no record 0")?;
    if matches!(job, Job::SelfUpdate(_)) && record0(pkg).as_ref() == Some(&image) {
        return Err("the package is the same image as that of rescue =".into());
    }
    match known.vendor_host(&image.sha256) {
        Some(name) => Err(format!(
            "known-sites names the image of rescue = as the maker's ({name}), so its sweep would count for \
             nothing"
        )),
        None => Ok(()),
    }
}

/// The verdict rules `text` name every milestone that the evidence of the sweep has to show.
// TRLC-LINKS: REQ-SDK-558
pub(super) fn milestones(text: &str, wanted: &[&str]) -> Result<(), String> {
    let named: BTreeSet<&str> = text
        .lines()
        .filter_map(|l| {
            l.trim()
                .strip_prefix("milestone ")?
                .split_whitespace()
                .next()
        })
        .collect();
    let missing: Vec<&str> = wanted
        .iter()
        .copied()
        .filter(|m| !named.contains(m))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!(
        "the verdict rules have no milestone {}, which the results have to show",
        missing.join(", ")
    ))
}

impl Sweep<'_> {
    /// All that can be known before the first run (`plan`: the items of the sweep). The parent's logs go through
    /// the same checks as at the end, with one cut that they stand for.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-558
    pub(super) fn before_first_run(&self, plan: &[String]) -> Result<(), String> {
        let c = self.c;
        let mut v = verifier(&self.pkg, c.with_host, (&self.ours, &self.job));
        if let Some(p) = &c.allow_changed {
            v.allow(p)?;
        }
        v.take_parent_run([
            &c.parent_log,
            &c.parent_update_log,
            &c.write_log,
            &c.base_image,
        ])?;
        let log = read_text(&c.parent_log);
        let cut = gate::SweepCut {
            desc: plan.first().ok_or("the plan is empty")?.clone(),
            recovered: true,
            logs: vec![log.clone(), log.clone()],
            sim_fast: false,
            reduced_inspect: false,
            origin: None,
            anomalies: Some(0),
            untouched: Some(0),
            no_dsp: false,
            keys_ignored: false,
            client: v.client().map(str::to_string),
        };
        let runs = self.out.join("start-check.txt");
        let one = [cut.desc.clone()];
        let r = self.check(&mut v, (&one, &[cut]), &runs);
        let _ = fs::remove_file(&runs);
        r.map_err(|e| format!("the parent run is no base for a sweep that can be recorded: {e}"))?;
        self.client_fits(v.client())?;
        self.rules_fit()?;
        self.trial(&log)
    }

    /// The client takes `client-args`, and it is the one that did the parent's update.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-558
    fn client_fits(&self, parent: Option<&str>) -> Result<(), String> {
        let own = crate::identity::token();
        if self.c.client.is_empty() && parent != Some(&own) {
            return Err(format!(
                "the parent's update was made by another client build ({}) than this one ({own}): run the \
                 parent again with this client",
                parent.unwrap_or("-")
            ));
        }
        if self.c.client_args.iter().any(|a| a == "--sim-fast") {
            return Err("client-args: runs with --sim-fast are no evidence".into());
        }
        for sub in ["update", "inspect"] {
            let mut a = vec![sub.to_string()];
            a.extend(self.c.client_args.iter().cloned());
            a.push("--help".into());
            let o = self
                .client_cmd(&a)?
                .stdin(Stdio::null())
                .output()
                .map_err(|e| format!("client: {e}"))?;
            if !o.status.success() {
                return Err(format!(
                    "the client refuses client-args for {sub}: {}",
                    String::from_utf8_lossy(&o.stderr).trim()
                ));
            }
        }
        Ok(())
    }

    // TRLC-LINKS: REQ-SDK-558
    fn rules_fit(&self) -> Result<(), String> {
        let rules = &self.c.rules;
        let text = fs::read_to_string(rules).map_err(|e| format!("{}: {e}", rules.display()))?;
        let mut wanted = vec![logcut::NORMAL_BOOT, logcut::SERVICE_REPLY];
        if !self.ours.is_empty() {
            wanted.push(logcut::RESCUE_ENTRY);
        }
        if matches!(self.job, Job::ByMaker) {
            wanted.push(gate::MAKER_IMAGE);
        }
        milestones(&text, &wanted).map_err(|e| format!("{}: {e}", rules.display()))
    }

    /// A run of [`TRIAL_S`] from the parent's card, with everything that the sweep gives its runs: the simulator
    /// takes it, is the parent's one, models the same unit ([`gate::sim_options`]), holds the recovery keys, and
    /// names the image that starts as the gate reads it.
    // TRLC-LINKS: REQ-SDK-052, REQ-SDK-526, REQ-SDK-555, REQ-SDK-558
    fn trial(&self, parent: &str) -> Result<(), String> {
        let mut args = self.run_start_args(&self.c.base_image);
        for (k, p) in [("--inputs", &self.c.keys), ("--verdict", &self.c.rules)] {
            args.extend([k.into(), p.to_string_lossy().into_owned()]);
        }
        // rules about USB need the port, which no client uses here
        let port = self.ports.take();
        args.extend(["--usbip".into(), format!("127.0.0.1:{}", port.port)]);
        args.extend(["--verdict-hold", "--no-dsp", "--time", TRIAL_S].map(String::from));
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        let o = self
            .sim_cmd(&a)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("simulator: {e}"))?;
        let log = String::from_utf8_lossy(&[o.stdout, o.stderr].concat()).into_owned();
        write_atomic(&self.out.join("trial.log"), log.as_bytes())?;
        let e = |m: String| {
            format!(
                "a trial run of the simulator ({}): {m}",
                self.out.join("trial.log").display()
            )
        };
        // no status 0: the verdict after so short a time is `undecided`
        if !log.lines().any(|l| l.starts_with(RAN_TO_ITS_END)) {
            let last = log.lines().last().unwrap_or_default();
            return Err(e(format!("it ended with {}: {last}", o.status)));
        }
        let commits = [&log, parent].map(gate::sim_commit);
        if commits[0] != commits[1] {
            return Err(e(format!(
                "it is another simulator than the parent's: {commits:?}"
            )));
        }
        let (now, before) = (gate::sim_options(&log), gate::sim_options(parent));
        if now != before {
            return Err(e(format!(
                "the parent run had other options for the unit than run-args give the sweep's runs: \
                 [{before}], there [{now}]. Run the parent again with the same"
            )));
        }
        let mode = gate::parse_sim_log(&log).0;
        if mode.as_deref() != Some(gate::TIMING_EXACT) {
            return Err(e(format!("its timing mode is {mode:?}, not --exact")));
        }
        if !logcut::held_recovery_keys(&log) {
            return Err(e(format!(
                "keys = {} does not hold FS6 and FS12 at power-on",
                self.c.keys.display()
            )));
        }
        // the first of `ours` is in record 0 of the parent's card, except in an install
        let starts = match &self.job {
            Job::Install(m) | Job::Undo(m) => record0(m),
            _ => self.rescue.as_ref().and_then(record0),
        };
        starts.map_or(Ok(()), |i| gate::ran_host_image(&log, &i).map_err(e))
    }
}
