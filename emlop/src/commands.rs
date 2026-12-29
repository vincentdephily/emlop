use crate::{config::*, datetime::*, proces::*, table::*};
use anyhow::Error;
use emlop_lib::*;
use log::{trace, warn};
use std::{collections::{BTreeMap, HashMap, HashSet},
          io::stdin};
use time::Timestamp;

/// Straightforward display of merge events
///
/// We store the start times in a hashmap to compute/print the duration when we reach a stop event.
pub fn cmd_log(gc: Conf, sc: ConfLog) -> Result<bool, Error> {
    let elog = ELog::new(&gc.logfiles)?.bounds(gc.from, gc.to)?
                                       .merge(sc.show.merge || sc.show.pkg || sc.show.tot)
                                       .unmerge(sc.show.unmerge || sc.show.pkg || sc.show.tot)
                                       .run(sc.show.run)
                                       .sync(sc.show.sync)
                                       .search(&sc.search, sc.exact)?;
    let mut merges: HashMap<String, (i64, bool)> = HashMap::new();
    let mut unmerges: HashMap<String, i64> = HashMap::new();
    let mut sync_start: Option<i64> = None;
    let mut found = 0;
    let h = ["Date", "Duration", "Package/Repo"];
    let mut tbl =
        Table::new(&gc).align_left(0).align_left(2).margin(2, " ").last(sc.last).header(h);
    for p in elog {
        match p {
            ELogLine::RunStart { ts, args, .. } => {
                found += 1;
                if found <= sc.first {
                    tbl.row([&[&FmtDate(ts)], &[], &[&"Emerge ", &args]]);
                }
            },
            ELogLine::MergeStart { ts, nv, .. } => {
                // This'll overwrite any previous entry, if a merge started but never finished
                merges.insert(nv.into_name_ver(), (ts, false));
            },
            ELogLine::MergeBin { nv, .. } => {
                if let Some((_, bin)) = merges.get_mut(nv.name_ver()) {
                    *bin = true;
                }
            },
            ELogLine::MergeStop { ts, ref nv, .. } => {
                found += 1;
                let (started, bin) = merges.remove(nv.name_ver()).unwrap_or((ts + 1, false));
                if found <= sc.first {
                    tbl.row([&[&FmtDate(if sc.starttime { started } else { ts })],
                             &[&FmtDur(ts - started)],
                             &[if bin { &gc.th.binmerge } else { &gc.th.merge }, &nv.name_ver()]]);
                }
            },
            ELogLine::UnmergeStart { ts, nv, .. } => {
                // This'll overwrite any previous entry, if an unmerge started but never finished
                unmerges.insert(nv.into_name_ver(), ts);
            },
            ELogLine::UnmergeStop { ts, nv, .. } => {
                found += 1;
                let started = unmerges.remove(nv.name_ver()).unwrap_or(ts + 1);
                if found <= sc.first {
                    tbl.row([&[&FmtDate(if sc.starttime { started } else { ts })],
                             &[&FmtDur(ts - started)],
                             &[&gc.th.unmerge, &nv.name_ver()]]);
                }
            },
            ELogLine::SyncStart { ts } => {
                // Some sync starts have multiple entries in old logs
                sync_start = Some(ts);
            },
            ELogLine::SyncStop { ts, repo } => {
                found += 1;
                let started = sync_start.take().unwrap_or(ts + 1);
                if found <= sc.first {
                    tbl.row([&[&FmtDate(if sc.starttime { started } else { ts })],
                             &[&FmtDur(ts - started)],
                             &[&gc.th.sync, &"Sync ", &repo]]);
                }
            },
        }
        if !gc.showskip && found >= sc.first {
            break;
        }
    }
    if gc.showskip && found >= sc.first {
        tbl.skiprow(&[&gc.th.skip, &"(skip last ", &(found - sc.first), &")"]);
    }
    Ok(found > 0)
}


/// Summary display of merge events
///
/// First loop is like cmd_list but we store the merge time for each ebuild instead of printing it.
/// Then we compute the stats per ebuild, and print that.
pub fn cmd_stats(gc: Conf, sc: ConfStats) -> Result<bool, Error> {
    let elog = ELog::new(&gc.logfiles)?.bounds(gc.from, gc.to)?
                                       .merge(sc.show.merge || sc.show.pkg || sc.show.tot)
                                       .unmerge(sc.show.unmerge || sc.show.pkg || sc.show.tot)
                                       .run(sc.show.run)
                                       .sync(sc.show.sync)
                                       .search(&sc.search, sc.exact)?;
    let moves = PkgMoves::new(&Mtimedb::new(&sc.mtimedbfile));
    let h = [sc.group.name(), "Logged emerges", "Install/Update", "Unmerge/Clean", "Sync"];
    let mut tblc = Table::new(&gc).align_left(0).margin(1, " ").header(h);
    let h = [sc.group.name(), "Repo", "Syncs", "Total time", "Predict time"];
    let mut tbls = Table::new(&gc).align_left(0).align_left(1).margin(1, " ").header(h);
    let h = [sc.group.name(),
             "Package",
             "Merges",
             "Total time",
             "Predict time",
             "Binmerges",
             "Total time",
             "Predict time",
             "Unmerges",
             "Total time",
             "Predict time"];
    let mut tblp = Table::new(&gc).align_left(0).align_left(1).margin(1, " ").header(h);
    let h = [sc.group.name(),
             "Merges",
             "Total time",
             "Average time",
             "Binmerges",
             "Total time",
             "Average time",
             "Unmerges",
             "Total time",
             "Average time"];
    let mut tblt = Table::new(&gc).align_left(0).margin(1, " ").header(h);
    let mut merge_start: HashMap<String, (i64, bool)> = HashMap::new();
    let mut unmerge_start: HashMap<String, i64> = HashMap::new();
    let mut pkg_time: BTreeMap<String, (Times, Times, Times)> = BTreeMap::new();
    let mut sync_start: Option<i64> = None;
    let mut sync_time: BTreeMap<String, Times> = BTreeMap::new();
    let mut run_args: BTreeMap<CmdKind, usize> = BTreeMap::new();
    let mut nextts = 0;
    let mut curts = 0;
    for p in elog {
        if !matches!(sc.group, Timespan::None) {
            let t = p.ts();
            if nextts == 0 {
                nextts = sc.group.next(t, gc.date_offset);
                curts = t;
            } else if t > nextts {
                let group = sc.group.at(curts, gc.date_offset);
                cmd_stats_group(&gc, &sc, &mut tblc, &mut tbls, &mut tblp, &mut tblt, group,
                                &run_args, &sync_time, &pkg_time);
                sync_time.clear();
                pkg_time.clear();
                run_args.clear();
                nextts = sc.group.next(t, gc.date_offset);
                curts = t;
            }
        }
        match p {
            ELogLine::RunStart { .. } => {
                *run_args.entry(p.cmd_kind()).or_insert(0) += 1;
            },
            ELogLine::MergeStart { ts, nv, .. } => {
                merge_start.insert(nv.into_name_ver(), (ts, false));
            },
            ELogLine::MergeBin { nv, .. } => {
                if let Some((_, bin)) = merge_start.get_mut(nv.name_ver()) {
                    *bin = true;
                }
            },
            ELogLine::MergeStop { ts, nv, .. } => {
                if let Some((start_ts, bin)) = merge_start.remove(nv.name_ver()) {
                    let (tc, tb, _) =
                        pkg_time.entry(nv.moved(&moves).into_part(sc.agg_by)).or_default();
                    if bin {
                        tb.insert(ts - start_ts);
                    } else {
                        tc.insert(ts - start_ts);
                    }
                }
            },
            ELogLine::UnmergeStart { ts, nv, .. } => {
                unmerge_start.insert(nv.into_name_ver(), ts);
            },
            ELogLine::UnmergeStop { ts, nv, .. } => {
                if let Some(start_ts) = unmerge_start.remove(nv.name_ver()) {
                    let (_, _, times) =
                        pkg_time.entry(nv.moved(&moves).into_part(sc.agg_by)).or_default();
                    times.insert(ts - start_ts);
                }
            },
            ELogLine::SyncStart { ts } => {
                // Some sync starts have multiple entries in old logs
                sync_start = Some(ts);
            },
            ELogLine::SyncStop { ts, repo } => {
                if let Some(start_ts) = sync_start.take() {
                    sync_time.entry(repo).or_default().insert(ts - start_ts);
                } else {
                    warn!("Sync stop without a start at {ts}")
                }
            },
        }
    }
    let group = sc.group.at(curts, gc.date_offset);
    cmd_stats_group(&gc, &sc, &mut tblc, &mut tbls, &mut tblp, &mut tblt, group, &run_args,
                    &sync_time, &pkg_time);
    // Controlled drop to ensure table order and insert blank lines
    let (ec, es, ep, et) = (tblc.has_rows(), tbls.has_rows(), tblp.has_rows(), tblt.has_rows());
    drop(tblc);
    if ec && es {
        println!();
    }
    drop(tbls);
    if (ec || es) && ep {
        println!();
    }
    drop(tblp);
    if (ec || es || ep) && et {
        println!();
    }
    drop(tblt);
    Ok(!pkg_time.is_empty() || !sync_time.is_empty())
}

// Reducing the arg count here doesn't seem worth it, for either readability or performance
#[allow(clippy::too_many_arguments)]
fn cmd_stats_group(gc: &Conf,
                   sc: &ConfStats,
                   tblc: &mut Table<5>,
                   tbls: &mut Table<5>,
                   tblp: &mut Table<11>,
                   tblt: &mut Table<10>,
                   group: String,
                   run_args: &BTreeMap<CmdKind, usize>,
                   sync_time: &BTreeMap<String, Times>,
                   pkg_time: &BTreeMap<String, (Times, Times, Times)>) {
    // Commands
    if sc.show.run && !run_args.is_empty() {
        let m = run_args.get(&CmdKind::Merge).unwrap_or(&0);
        let c = run_args.get(&CmdKind::Clean).unwrap_or(&0);
        let s = run_args.get(&CmdKind::Sync).unwrap_or(&0);
        tblc.row([&[&group],
                  &[&gc.th.cnt, &(m + c + s)],
                  &[&gc.th.cnt, m],
                  &[&gc.th.cnt, c],
                  &[&gc.th.cnt, s]]);
    }
    // Syncs
    if sc.show.sync && !sync_time.is_empty() {
        for (repo, time) in sync_time {
            tbls.row([&[&group],
                      &[&gc.th.sync, repo],
                      &[&gc.th.cnt, &time.count],
                      &[&FmtDur(time.tot)],
                      &[&FmtDur(time.pred(sc.lim, sc.avg).unwrap_or(-1))]]);
        }
    }
    // Packages
    if sc.show.pkg && !pkg_time.is_empty() {
        for (pkg, (merge, binmerge, unmerge)) in pkg_time {
            tblp.row([&[&group],
                      &[&gc.th.pkg, pkg],
                      &[&gc.th.cnt, &merge.count],
                      &[&FmtDur(merge.tot)],
                      &[&FmtDur(merge.pred(sc.lim, sc.avg).unwrap_or(-1))],
                      &[&gc.th.cnt, &binmerge.count],
                      &[&FmtDur(binmerge.tot)],
                      &[&FmtDur(binmerge.pred(sc.lim, sc.avg).unwrap_or(-1))],
                      &[&gc.th.cnt, &unmerge.count],
                      &[&FmtDur(unmerge.tot)],
                      &[&FmtDur(unmerge.pred(sc.lim, sc.avg).unwrap_or(-1))]]);
        }
    }
    // Totals
    if sc.show.tot && !pkg_time.is_empty() {
        let mut merge_time = 0;
        let mut merge_count = 0;
        let mut binmerge_time = 0;
        let mut binmerge_count = 0;
        let mut unmerge_time = 0;
        let mut unmerge_count = 0;
        for (merge, binmerge, unmerge) in pkg_time.values() {
            merge_time += merge.tot;
            merge_count += merge.count;
            binmerge_time += binmerge.tot;
            binmerge_count += binmerge.count;
            unmerge_time += unmerge.tot;
            unmerge_count += unmerge.count;
        }
        tblt.row([&[&group],
                  &[&gc.th.cnt, &merge_count],
                  &[&FmtDur(merge_time)],
                  &[&FmtDur(merge_time.checked_div(merge_count).unwrap_or(-1))],
                  &[&gc.th.cnt, &binmerge_count],
                  &[&FmtDur(binmerge_time)],
                  &[&FmtDur(binmerge_time.checked_div(binmerge_count).unwrap_or(-1))],
                  &[&gc.th.cnt, &unmerge_count],
                  &[&FmtDur(unmerge_time)],
                  &[&FmtDur(unmerge_time.checked_div(unmerge_count).unwrap_or(-1))]]);
    }
}

/// Display proces tree
fn proc_rows(now: i64,
             tbl: &mut Table<3>,
             einfo: &EmergeInfo,
             proc: &Proc,
             depth: usize,
             gc: &Conf,
             sc: &ConfPred) {
    // Print current level
    if depth < sc.pdepth {
        tbl.row([&[&FmtProc(proc, depth, sc.pwidth)], &[&FmtDur(now - proc.start)], &[]]);
    }
    // Either recurse with children...
    if depth + 1 < sc.pdepth {
        for child in einfo.children_of(proc.pid) {
            proc_rows(now, tbl, einfo, child, depth + 1, gc, sc);
        }
    }
    // ...or print skipped rows
    else if gc.showskip {
        let count = einfo.count(proc.pid) - 1;
        if count > 0 {
            tbl.skiprow(&[&"  ".repeat(depth + 1), &gc.th.skip, &"(skip ", &count, &" below)"]);
        }
    }
}

/// Predict future merge time
///
/// Very similar to cmd_summary except we want total build time for a list of ebuilds.
pub fn cmd_predict(gc: Conf, mut sc: ConfPred) -> Result<bool, Error> {
    let now = Timestamp::now().as_seconds();
    let last = if sc.show.tot { sc.last.saturating_add(1) } else { sc.last };
    let mut tbl = Table::new(&gc).align_left(0).align_left(2).margin(2, " ").last(last);

    // Gather and print info about current merge process. Return early if there won't be anything to
    // predict (no stdin, no emerge process, and no unconditional resume)
    let einfo = EmergeInfo::new(&mut sc.tmpdirs);
    if einfo.roots.is_empty() && gc.ttyin && matches!(sc.resume, ResumeKind::No | ResumeKind::Auto)
    {
        tbl.row([&[&"Nothing to predict: no emerge running"], &[], &[]]);
        return Ok(false);
    }
    if sc.show.run {
        for rootproc in einfo.roots.iter().filter_map(|&p| einfo.procs.get(&p)) {
            proc_rows(now, &mut tbl, &einfo, rootproc, 0, &gc, &sc);
        }
    }
    tbl.header_done();

    // Parse emerge log.
    let elog = ELog::new(&gc.logfiles)?.bounds(gc.from, gc.to)?;
    let mdb = Mtimedb::new(&sc.mtimedbfile);
    let moves = PkgMoves::new(&mdb);
    let mut started: BTreeMap<String, (i64, bool)> = BTreeMap::new();
    let mut times: HashMap<(String, bool), Times> = HashMap::new();
    for p in elog {
        match p {
            ELogLine::MergeStart { ts, nv, .. } => {
                started.insert(nv.into_name_ver(), (ts, false));
            },
            ELogLine::MergeBin { nv, .. } => {
                if let Some((_, bin)) = started.get_mut(nv.name_ver()) {
                    *bin = true;
                }
            },
            ELogLine::MergeStop { ts, nv, .. } => {
                if let Some((start_ts, bin)) = started.remove(nv.name_ver()) {
                    times.entry((nv.into_moved_name(&moves), bin))
                         .or_default()
                         .insert(ts - start_ts);
                }
            },
            _ => unreachable!("Should only receive LogEvent::{{Start,Step,Stop}}"),
        }
    }

    // Build list of packages to predict, either from stdin or from the current system state
    let pkgs: Vec<Pkg> = if gc.ttyin {
        // From resume list
        let mut r = mdb.resume_list(sc.resume);
        // Plus specific emerge processes
        for p in einfo.pkgs.iter() {
            if !r.contains(p) {
                r.push(p.clone())
            }
        }
        // Plus emerge.log after main process start time, if we didn't see specific processes
        if einfo.pkgs.is_empty() {
            for (p, (t, b)) in started.iter() {
                if *t > einfo.start && r.iter().all(|r| r.nv.name_ver() != p) {
                    r.push(Pkg::try_new(p, *b).expect("started key should parse as Pkg"))
                }
            }
        }
        r
    } else {
        // From portage's stdout
        get_pretend(stdin(), "STDIN")
    };
    trace!("pending: {pkgs:?}");
    if pkgs.is_empty() {
        if gc.ttyin {
            tbl.row([&[&"Nothing to predict: empty resume list, no matching process"], &[], &[]]);
        } else {
            tbl.row([&[&"Nothing to predict: no ebuild in stdin"], &[], &[]]);
        }
        return Ok(false);
    }

    // Gather and print per-package and indivudual stats.
    let mut totcount = 0;
    let mut totbuild = 0;
    let mut totbin = 0;
    let mut totunknown = 0;
    let mut totpredict = 0;
    let mut totelapsed = 0;
    for p in pkgs {
        totcount += 1;
        if p.bin {
            totbin += 1;
        } else {
            totbuild += 1;
        }
        // Find the elapsed time, if currently running
        let elapsed = match started.remove(p.nv.name_ver()) {
            Some((s, _)) if einfo.pkgs.contains(&p) => now - s,
            Some((s, _)) if einfo.pkgs.is_empty() && s > einfo.start => now - s,
            _ => 0,
        };

        // Find the predicted time and adjust counters
        let (fmtpred, pred) = if let Some(t) = times.get(&(p.nv.name().to_owned(), p.bin))
                                 && let Some(pred) = t.pred(sc.lim, sc.avg)
        {
            (FmtDur(pred), pred)
        } else {
            totunknown += 1;
            let u = if p.bin { sc.unknownb } else { sc.unknownc };
            (FmtDur(u).unsure(), u)
        };
        totpredict += std::cmp::max(0, pred - elapsed);
        totelapsed += elapsed;

        // Done
        if sc.show.merge && totcount <= sc.first {
            if elapsed > 0 {
                let stage = get_buildlog(&p, &sc.tmpdirs, 50).unwrap_or_default();
                tbl.row([&[if p.bin { &gc.th.binpkg } else { &gc.th.pkg }, &p.nv.name_ver()],
                         &[&fmtpred],
                         &[&gc.th.clr, &"- ", &FmtDur(elapsed), &gc.th.clr, &stage]]);
            } else {
                tbl.row([&[if p.bin { &gc.th.binpkg } else { &gc.th.pkg }, &p.nv.name_ver()],
                         &[&fmtpred],
                         &[]]);
            }
        }
    }
    let lastskip = totcount.saturating_sub(sc.first);
    if sc.show.merge && gc.showskip && lastskip > 0 {
        tbl.skiprow(&[&gc.th.skip, &"(skip last ", &lastskip, &")"]);
    }
    // Print summary line
    if sc.show.tot {
        let mut s: Vec<&dyn Disp> = vec![&"Estimate for "];
        if totbuild > 0 {
            s.extend([&gc.th.cnt as &dyn Disp,
                      &totbuild,
                      &gc.th.clr,
                      if totbuild > 1 { &" builds" } else { &" build" }]);
        }
        if totbin > 0 {
            s.extend([if totbuild > 0 { &", " } else { &"" } as &dyn Disp,
                      &gc.th.cnt,
                      &totbin,
                      &gc.th.clr,
                      if totbin > 1 { &" binaries" } else { &" binary" }]);
        }
        if totunknown > 0 {
            s.extend([&", " as &dyn Disp, &gc.th.cnt, &totunknown, &gc.th.clr, &" unknown"]);
        }
        let e = FmtDur(totelapsed);
        if totelapsed > 0 {
            s.extend([&", " as &dyn Disp, &e, &gc.th.clr, &" elapsed"]);
        }
        tbl.row([&s,
                 &[&FmtDur(totpredict), &gc.th.clr],
                 &[&"@ ", &gc.th.dur, &FmtDate(now + totpredict)]]);
    }
    Ok(totcount > 0)
}

struct Stats {
    /// Number of values
    count: usize,
    /// Minimum value
    min: f64,
    /// Minimum value
    max: f64,
    /// Arithmetic mean of absolute values
    arith: f64,
    /// Standard deviation of values
    stddev: f64,
}
impl Stats {
    /// Extract basic statistics from float list
    fn from(vals: &[f64]) -> Self {
        let arith = vals.iter().copied().map(f64::abs).sum::<f64>() / vals.len() as f64;
        let variance = vals.iter().map(|&v| (v - arith).powi(2)).sum::<f64>() / vals.len() as f64;
        Self { count: vals.len(),
               min: vals.iter().copied().reduce(f64::min).unwrap_or(f64::NAN),
               max: vals.iter().copied().reduce(f64::max).unwrap_or(f64::NAN),
               arith,
               stddev: variance.sqrt() }
    }
}

pub fn cmd_accuracy(gc: Conf, sc: ConfAccuracy) -> Result<bool, Error> {
    let elog = ELog::new(&gc.logfiles)?.bounds(gc.from, gc.to)?.search(&sc.search, sc.exact)?;
    let mut pkg_starts: HashMap<String, (i64, bool)> = HashMap::new();
    let mut pkg_times: BTreeMap<(String, bool), Times> = BTreeMap::new();
    let mut pkg_errs: BTreeMap<(String, bool), Vec<f64>> = BTreeMap::new();
    let mut found = 0;
    let h = ["Date", "Package", "Real", sc.avg.as_str(), "Samples", "Error %"];
    let mut tbl = Table::new(&gc).align_left(0).align_left(1).last(sc.last).header(h);
    for p in elog {
        match p {
            ELogLine::MergeStart { ts, nv, .. } => {
                // This'll overwrite any previous entry, if a merge started but never finished
                pkg_starts.insert(nv.into_name_ver(), (ts, false));
            },
            ELogLine::MergeBin { nv, .. } => {
                if let Some((_, bin)) = pkg_starts.get_mut(nv.name_ver()) {
                    *bin = true;
                }
            },
            ELogLine::MergeStop { ts, nv, .. } => {
                found += 1;
                if let Some((start, bin)) = pkg_starts.remove(nv.name_ver()) {
                    let times = pkg_times.entry((nv.name().to_owned(), bin)).or_default();
                    let real = ts - start;
                    let samples = times.count.min(sc.lim.into());
                    match times.pred(sc.lim, sc.avg) {
                        None => {
                            if sc.show.merge {
                                tbl.row([&[&FmtDate(ts)],
                                         &[if bin { &gc.th.binmerge } else { &gc.th.merge },
                                           &nv.name_ver()],
                                         &[&FmtDur(real)],
                                         &[],
                                         &[],
                                         &[]])
                            }
                        },
                        Some(pred) => {
                            let err = (pred - real) as f64 * 100.0 / real as f64;
                            if sc.show.merge {
                                tbl.row([&[&FmtDate(ts)],
                                         &[if bin { &gc.th.binmerge } else { &gc.th.merge },
                                           &nv.name_ver()],
                                         &[&FmtDur(real)],
                                         &[&FmtDur(pred)],
                                         &[&gc.th.cnt, &samples],
                                         &[&gc.th.clr, &format!("{err:.1}")]])
                            }
                            pkg_errs.entry((nv.into_name(), bin)).or_default().push(err);
                        },
                    }
                    times.insert(real);
                }
                if found >= sc.first {
                    break;
                }
            },
            e => panic!("Unexpected {e:?}"),
        }
    }
    drop(tbl);

    if sc.show.pkg {
        let h = ["Package", "Estimates", "Min", "Max", "Abs arith mean", "Stddev"];
        let mut tbl = Table::new(&gc).align_left(0).header(h);
        for (&(ref p, b), errs) in &pkg_errs {
            let s = Stats::from(errs);
            tbl.row([&[if b { &gc.th.binpkg } else { &gc.th.pkg }, &p],
                     &[&gc.th.cnt, &s.count],
                     &[&gc.th.clr, &format!("{:.1}", s.min)],
                     &[&format!("{:.1}", s.max)],
                     &[&format!("{:.1}", s.arith)],
                     &[&format!("{:.1}", s.stddev)]]);
        }
    }

    if sc.show.tot {
        let mut tbl =
            Table::new(&gc).header(["Estimates", "Min", "Max", "Abs arith mean", "Stddev"]);
        let errs: Vec<f64> = pkg_errs.values().flatten().copied().collect();
        let s = Stats::from(&errs);
        tbl.row([&[&gc.th.cnt, &s.count],
                 &[&gc.th.clr, &format!("{:.1}", s.min)],
                 &[&format!("{:.1}", s.max)],
                 &[&format!("{:.1}", s.arith)],
                 &[&format!("{:.1}", s.stddev)]]);
    }
    Ok(found > 0)
}

pub fn cmd_complete(gc: Conf, sc: ConfComplete) -> Result<bool, Error> {
    // Generate standard clap completions
    #[cfg(feature = "clap_complete")]
    if let Some(s) = &sc.shell {
        let mut cli = build_cli();
        let shell = clap_complete::Shell::from_str(s).expect("Unsupported shell");
        clap_complete::generate(shell, &mut cli, "emlop", &mut std::io::stdout());
        return Ok(true);
    }
    // Look for (un)merged matching packages in the log and print each once
    let term: Vec<_> = sc.pkg.map_or(vec![], |p| vec![p]);
    let elog = ELog::new(&gc.logfiles)?.search(&term, false)?;
    let mut pkgs: HashSet<String> = HashSet::new();
    for p in elog {
        if let ELogLine::MergeStart { nv, .. } = p {
            let e = nv.into_name();
            if !pkgs.contains(&e) {
                println!("{e}");
                pkgs.insert(e);
            }
        }
    }
    Ok(true)
}


#[cfg(test)]
mod tests {
    use super::*;

    /// Shows the whole system's processes.
    /// Mainly useful as an interactive test, use `cargo test -- --nocapture procs_pid1`.
    // todo: convert to example
    #[test]
    fn procs_pid1() {
        let _ = env_logger::try_init();
        let (gc, mut sc) = ConfPred::from_str("emlop p --pdepth 4");
        let mut tbl = Table::new(&gc).align_left(0).align_left(2).margin(2, " ");
        let now = Timestamp::now().as_seconds();
        let einfo = EmergeInfo::new(&mut sc.tmpdirs);
        proc_rows(now, &mut tbl, &einfo, einfo.procs.get(&1).unwrap(), 0, &gc, &sc);
        println!("{}", tbl.to_string());
    }

    /// Check indentation and skipping
    #[test]
    fn procs_hierarchy() {
        let (gc, sc) = ConfPred::from_str("emlop p --pdepth 3 --color=n --output=c --showskip");
        let mut tbl = Table::new(&gc).align_left(0).align_left(2).margin(2, " ");
        let einfo = EmergeInfo::mock([(ProcKind::Other, "a", 1, 0),
                                      (ProcKind::Other, "a.a", 2, 1),
                                      (ProcKind::Other, "a.b", 3, 1),
                                      (ProcKind::Other, "a.a.a", 4, 2),
                                      (ProcKind::Other, "a.a.b", 5, 2),
                                      (ProcKind::Other, "a.b.a", 6, 3),
                                      // basic skip
                                      (ProcKind::Other, "a.a.a.a", 7, 4),
                                      // nested/sibling skip
                                      (ProcKind::Other, "a.a.b.a", 8, 5),
                                      (ProcKind::Other, "a.a.b.a.a", 9, 8),
                                      (ProcKind::Other, "a.a.b.b", 10, 5)]);
        let out = r#"1 a                   9
  2 a.a               8
    4 a.a.a           6
      (skip 1 below)   
    5 a.a.b           5
      (skip 3 below)   
  3 a.b               7
    6 a.b.a           4
"#;
        proc_rows(10, &mut tbl, &einfo, einfo.procs.get(&1).unwrap(), 0, &gc, &sc);
        assert_eq!(tbl.to_string(), out);
    }
}
