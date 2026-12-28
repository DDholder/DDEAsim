"""在 Windows 上运行 A4 桌面验收。

测试发布包时，将 DDEA_DESKTOP_HOST 指向解压后的 DDEAsim.exe。
V09 另需将 DDEA_A4_G1_RECORD 指向历史 G2 生成的 base-circuit 完整运行记录。
测试在临时副本中用当前 CLI 重放这份记录，不要求用户入口能打开旧工程。

    python -B crates/desktop/tests/webview2_a4.py -v

Exercises real desktop_host.exe + WebView2 + compiled React Workbench UI +
ddea_worker.exe + ddea_cblock_runner.exe end-to-end for Stage A4:
1. V09: L1/L2 model diff (valid + 4 error fixtures), Double-Pulse Test (DPT)
   metrics, L1 execution compatibility on L2-annotated .ddec, short-window
   gate extraction & open-loop L2 replay with permanent open-loop banners.
2. V10: Batch dashboard strict caseId sorting, status filter, non-green
   incomplete/failed guard, 1-click drill-down (P2 run, formal THD/Energy run,
   failed/not_executed diagnostics), THD & Energy Breakdown UI, and async
   batch.run / batch.updated lifecycle.
3. V11: Sweep overlay (active L0 curve import + JSON + CSV), Hz <-> rad/s
   toggle, MissingBands, invalid point markers, mod-360 deg crossovers table,
   and JSON/Markdown/HTML comparison report export with provenance on disk.
4. V04/V06 G3: Controlled C-Block build & symbolic debug via ddea_cblock_runner.exe:
   untrusted read-only block (trust.denied), TrustGate grant, debug (-O0 -g)
   compile with symbols (.pdb/.dll), pauseForDebugger + breakpoint surviving
   >10s without worker timeout kill, resume to breakpoint, and Force Stop.
"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import math
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import threading
import unittest
from urllib.parse import urlsplit
import zlib

ROOT = Path(__file__).resolve().parents[3]
HOST = Path(os.getenv('DDEA_DESKTOP_HOST', ROOT / 'target/release/desktop_host.exe'))
PACKAGED = (HOST.parent / 'runtime/ddea.exe').is_file()
CLI = HOST.parent / 'runtime/ddea.exe' if PACKAGED else HOST.with_name('ddea.exe')
UI = HOST.parent / 'ui' if PACKAGED else ROOT / 'ui/packages/workbench/dist'
WIRED = (HOST.parent / 'fixtures' if PACKAGED else ROOT / 'tests/app/fixtures') / 'wired'
A3_FIXTURES = ROOT / 'tests/app/fixtures/a3'
A4_FIXTURES = ROOT / 'tests/app/fixtures/a4'


DRIVER_JS = r"""
(() => {
  const webview = window.chrome.webview;
  const post = webview.postMessage.bind(webview);
  const replies = [];
  let rendered = null;
  let uncaught = null;

  webview.postMessage = (message) => {
    if (message && message.type === 'a3.rendered') {
      rendered = message;
    } else if (!message || message.type !== 'scope.rendered') {
      post(message);
    }
  };

  webview.addEventListener('message', ({ data }) => {
    if (data) replies.push(data);
  });

  window.addEventListener('error', (e) => {
    uncaught = e.message || String(e);
  });

  let seq = 1;
  const sendIpc = (type, payload) => {
    post({
      protocolVersion: '1.0',
      id: 'a4-e2e-' + (seq++),
      type,
      payload,
    });
  };

  const openScope = window.open.bind(window);
  let scopeWindow;
  window.open = (...args) => (scopeWindow = openScope(...args));
  const find = (sel) => document.querySelector(sel) ?? (!scopeWindow?.closed && scopeWindow?.document.querySelector(sel));
  const findAll = (sel) => [...document.querySelectorAll(sel)];
  const testEl = (id) => find(`[data-testid="${id}"]`);

  const until = async (get, label, timeoutMs = 30000) => {
    const deadline = performance.now() + timeoutMs;
    while (true) {
      if (uncaught) {
        throw new Error(`Uncaught UI error while waiting for ${label}: ${uncaught}`);
      }
      const val = get();
      if (val) return val;
      if (performance.now() > deadline) {
        throw new Error(
          `Timeout (${timeoutMs}ms) waiting for ${label}; replies=${replies
            .map((m) => m.type)
            .slice(-15)
            .join(',')}; body=${document.body.innerText.slice(0, 800)}`,
        );
      }
      await new Promise((r) => setTimeout(r, 30));
    }
  };

  const reply = (type, start = 0, accept = () => true, timeoutMs = 30000) =>
    until(
      () => replies.slice(start).find((m) => m.type === type && accept(m.payload))?.payload,
      type,
      timeoutMs,
    );

  const click = async (id, timeoutMs = 30000) => {
    const btn = await until(() => {
      const el = testEl(id);
      return el && !el.disabled ? el : null;
    }, id, timeoutMs);
    btn.click();
    return btn;
  };

  const setInput = (element, value) => {
    const proto = Object.getPrototypeOf(element);
    const desc = Object.getOwnPropertyDescriptor(proto, 'value');
    if (desc && desc.set) {
      desc.set.call(element, value);
    } else {
      element.value = value;
    }
    element.dispatchEvent(
      new Event(element.tagName === 'SELECT' ? 'change' : 'input', { bubbles: true }),
    );
  };

  const setCheckbox = (element, checked) => {
    if (Boolean(element.checked) !== Boolean(checked)) {
      element.click();
    }
  };

  const postHttp = (path, data) =>
    fetch(path, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(data),
    });

  async function runV09(cfg) {
    const ev = { diffErrors: {} };
    await reply('project.loaded');
    await until(() => rendered?.payload, 'React A3 render');

    // 1. Valid L2 model diff
    await click('tab-l2');
    await until(() => testEl('model-l2-panel'), 'ModelL2Panel');
    let cur = replies.length;
    await click('l2-preview-diff-btn');
    ev.validDiff = await reply('model.diffResult', cur);
    await until(
      () => testEl('l2-diff-status-badge')?.textContent.includes('L1/L2 差异校验通过'),
      'valid diff badge',
    );
    ev.validBadge = testEl('l2-diff-status-badge').textContent;
    ev.validTableText = testEl('l2-diff-table').innerText;

    // 2. Four V09 error fixtures
    for (const [key, path] of Object.entries(cfg.errorFixtures)) {
      cur = replies.length;
      sendIpc('project.openPath', { path });
      await reply('project.loaded', cur);
      await click('tab-l2');
      cur = replies.length;
      await click('l2-preview-diff-btn');
      const diff = await reply('model.diffResult', cur);
      await until(
        () => testEl('l2-diff-status-badge')?.textContent.includes('L1/L2 差异错误'),
        `error badge for ${key}`,
      );
      ev.diffErrors[key] = {
        diff,
        badge: testEl('l2-diff-status-badge').textContent,
        diagText: testEl('l2-diff-diagnostics')?.innerText || '',
      };
    }

    // 3. Reopen valid fixture, load DPT; then open L2-annotated coupled Buck, run L1, preview & run short-window L2
    cur = replies.length;
    sendIpc('project.openPath', { path: cfg.validFixture });
    await reply('project.loaded', cur);
    await click('tab-l2');

    cur = replies.length;
    await click('l2-load-dpt-btn');
    ev.dptResult = await reply('l2.result', cur);
    await until(() => testEl('l2-dpt-metrics'), 'DPT metrics card');
    ev.dptMetricsText = testEl('l2-dpt-metrics').innerText;

    // 带 L2 参数的闭环 Buck 必须通过实际接线确定器件逻辑和短窗初态。
    cur = replies.length;
    sendIpc('project.openPath', { path: cfg.runnableFixture });
    await reply('project.loaded', cur);

    cur = replies.length;
    await click('job-run-btn');
    ev.l1Job = await reply('job.status', cur, (p) => p.status === 'completed');
    ev.l1RunLoaded = await reply('run.loaded', cur, (p) => p.isComplete === true);
    const committed = (m, source) => m.events.filter(
      e => e.source === source && e.time >= 0.00001 && e.time <= 0.00003);
    ev.l1Edges = committed(ev.l1RunLoaded, 'gate.Q1');
    await click('tab-l2');
    const migratedGate = await until(() => testEl('l2-gate-signal-input'), '通用 L1 门极信号');
    setInput(migratedGate, 'G["Q1"]');
    setInput(testEl('l2-bus-voltage'), 'V["in","0"]');
    setInput(testEl('l2-inductor-current'), 'I["L1"]');
    setInput(testEl('l2-window-start-input'), '0.00001');
    setInput(testEl('l2-window-end-input'), '0.00003');
    await until(() => migratedGate.value === 'G["Q1"]' &&
      testEl('l2-bus-voltage').value === 'V["in","0"]' &&
      testEl('l2-inductor-current').value === 'I["L1"]', '器件状态与已测量的母线、电感初值');
    cur = replies.length;
    await click('l2-preview-window-btn');
    ev.migratedPreview = await reply('l2.shortWindowPreview', cur);
    if (!ev.migratedPreview.gateTransitions.length) {
      throw new Error('通用 L1 门极沿未恢复 ' + JSON.stringify(ev.migratedPreview));
    }
    cur = replies.length;
    await click('l2-run-window-btn');
    const migrated = await reply('l2.result', cur);
    if (migrated.status !== 'completed') throw new Error(JSON.stringify(migrated.diagnostics));
    ev.migrated = {metrics: migrated.metrics, openLoopReplay: migrated.openLoopReplay, label: migrated.openLoopLabel};
    await until(() => testEl('l2-replay-result-card'), '通用 L1 短窗结果');

    // 历史通道独立于新接线图。切换到独立控制模板，加载已通过 CLI 重放校验的记录。
    cur = replies.length;
    sendIpc('project.openPath', {path: cfg.controlFixture});
    await reply('project.loaded', cur);
    cur = replies.length;
    sendIpc('run.loadPath', {path: cfg.g1Record});
    const legacy = await reply('run.loaded', cur, p => p.runId === cfg.g1Id);
    ev.legacy = {engine: legacy.engine, complete: legacy.isComplete, edges: committed(legacy, 'gate')};

    await click('tab-l2');
    await until(() => testEl('l2-short-window-section'), 'short-window section');

    // 与通用 L1 记录选择相同时间范围（10 µs～30 µs）。
    const gateInput = testEl('l2-gate-signal-input');
    await until(() => [...gateInput.options].some(o => o.value === 'gate'), '已加载 G1 通道');
    setInput(gateInput, 'gate');
    setInput(testEl('l2-window-start-input'), '0.00001');
    setInput(testEl('l2-window-end-input'), '0.00003');

    cur = replies.length;
    await click('l2-preview-window-btn');
    ev.shortPreview = await reply('l2.shortWindowPreview', cur);
    if (!ev.shortPreview.gateTransitions.length || ev.shortPreview.gateTransitions[0].side !== 'right') {
      throw new Error('缺少已提交的右侧门极沿 ' + JSON.stringify({
        engine: legacy.engine, gate: gateInput.value, preview: ev.shortPreview,
      }));
    }
    await until(() => testEl('l2-window-preview-card'), 'short-window preview card');
    ev.previewText = testEl('l2-window-preview-card').innerText;

    cur = replies.length;
    await click('l2-run-window-btn');
    ev.shortL2 = await reply('l2.result', cur);
    await until(() => testEl('l2-replay-result-card'), 'L2 replay result card');
    ev.openLoopBadge = testEl('l2-open-loop-badge').textContent;
    ev.replayCardText = testEl('l2-replay-result-card').innerText;
    ev.replayMetricsText = testEl('l2-replay-metrics').innerText;

    // Open in Scope and verify permanent open-loop banner on canvas
    await click('l2-overlay-scope-btn');
    const banner = await until(() => testEl('scope-open-loop-banner'), 'scope open-loop banner');
    ev.scopeOpenLoopBanner = banner.textContent;
    ev.scopeBoxSelectBtn = testEl('scope-box-select-btn')?.textContent || '';

    return ev;
  }

  async function runV10(cfg) {
    const ev = {};
    await reply('project.loaded');
    await until(() => rendered?.payload, 'React A3 render');

    await click('tab-batch');
    await until(() => testEl('batch-panel'), 'BatchPanel');

    // 1. Load recorded batch summary
    setInput(testEl('batch-path-input'), cfg.summaryPath);
    let cur = replies.length;
    await click('batch-load-btn');
    ev.loadedSummary = await reply('batch.updated', cur);
    await until(() => testEl('batch-cases-table'), 'batch cases table');

    ev.orderedCaseIds = findAll('[data-testid="batch-cases-table"] tbody tr').map((tr) =>
      tr.getAttribute('data-case-id'),
    );
    const guard = testEl('batch-overall-banner');
    ev.guardAllPassedAttr = guard.getAttribute('data-all-passed');
    ev.guardClassName = guard.className;
    ev.guardText = guard.innerText;
    ev.resourceStatsText = testEl('batch-resource-stats').innerText;

    // 2. Filter by failed and not_executed
    const filterSel = testEl('batch-status-filter');
    setInput(filterSel, 'failed');
    await until(
      () => findAll('[data-testid="batch-cases-table"] tbody tr').length === 1,
      'failed filter',
    );
    ev.failedFilteredIds = findAll('[data-testid="batch-cases-table"] tbody tr').map((tr) =>
      tr.getAttribute('data-case-id'),
    );

    setInput(filterSel, 'not_executed');
    await until(
      () => findAll('[data-testid="batch-cases-table"] tbody tr').length === 1,
      'not_executed filter',
    );
    ev.notExecFilteredIds = findAll('[data-testid="batch-cases-table"] tbody tr').map((tr) =>
      tr.getAttribute('data-case-id'),
    );

    setInput(filterSel, 'all');
    await until(
      () => findAll('[data-testid="batch-cases-table"] tbody tr').length === 4,
      'all filter restored',
    );

    // 3. Drill-down into failed & not_executed diagnostics
    await click('batch-drill-btn-case_03_fault');
    await until(() => find('.diagnostics-dock-panel'), 'failed diagnostics dock');
    ev.failedDrillDiagText = find('.diagnostics-dock-panel').innerText;
    await click('dialog-close');

    await click('batch-drill-btn-case_04_follow_on');
    await until(
      () => find('.diagnostics-dock-panel')?.innerText.includes('case_03_fault'),
      'not_executed diagnostics dock',
    );
    ev.notExecDrillDiagText = find('.diagnostics-dock-panel').innerText;
    await click('dialog-close');

    // 4. Drill-down into formal run with THD & Energy Breakdown
    cur = replies.length;
    await click('batch-drill-btn-case_01_pfc_nominal');
    ev.thdRunLoaded = await reply('run.loaded', cur, (p) => p.runId === 'pfc_formal_run');
    await click('tab-batch');
    await until(() => testEl('thd-card-i_ac'), 'THD card');
    await until(() => testEl('energy-breakdown-card'), 'Energy breakdown card');
    ev.thdCardText = testEl('thd-card-i_ac').innerText;
    ev.energyCardText = testEl('energy-breakdown-card').innerText;

    // 5. Drill-down into real P2 Buck run
    cur = replies.length;
    await click('batch-drill-btn-case_02_pfc_lowline');
    ev.p2RunLoaded = await reply('run.loaded', cur, (p) => p.format === 'ddea.p2/1');

    // 6. Async batch.run via BatchSuiteSpec JSON in BatchPanel
    await click('tab-batch');
    const suiteTextArea = testEl('batch-suite-textarea');
    const details = suiteTextArea.closest('details');
    if (details) details.open = true;
    setInput(suiteTextArea, JSON.stringify(cfg.suiteSpec));
    cur = replies.length;
    await click('batch-run-btn');
    ev.asyncStarted = await reply('batch.updated', cur, (p) => p.running === true);
    ev.asyncFinal = await reply('batch.updated', cur, (p) => p.running === false, 30000);

    return ev;
  }

  async function runV11(cfg) {
    const ev = { reports: {} };
    await reply('project.loaded');
    await until(() => rendered?.payload, 'React A3 render');

    // 1. Analyze active L0 curve in TuningBodePanel
    await click('tab-tuning');
    setInput(await until(() => testEl('tuning-source'), 'tuning-source'), 'buck_l0');
    let cur = replies.length;
    await click('tuning-analyze-btn');
    const tuningRes = await reply('tuning.result', cur);
    if (!tuningRes.ok) throw new Error('tuning.result failed: ' + JSON.stringify(tuningRes));

    // 2. Switch to SweepOverlayPanel and import active L0 curve
    await click('tab-sweep');
    await until(() => testEl('sweep-overlay-panel'), 'SweepOverlayPanel');
    cur = replies.length;
    await click('sweep-import-l0-btn');
    ev.overlayAfterL0 = await reply('sweep.overlayResult', cur);

    // 3. Import JSON (L1_injection) & CSV (prototype_measured) via inline paste UI
    const pasteArea = testEl('sweep-paste-textarea');
    const details = pasteArea.closest('details');
    if (details) details.open = true;
    const formatSel = pasteArea.parentElement.querySelector('select');

    setInput(testEl('sweep-source-kind-select'), 'L1_injection');
    setInput(formatSel, 'json');
    setInput(pasteArea, cfg.l1JsonText);
    cur = replies.length;
    await click('sweep-import-paste-btn');
    ev.l1Imported = await reply('sweep.curveImported', cur);
    ev.overlayAfterL1 = await reply('sweep.overlayResult', cur);

    setInput(testEl('sweep-source-kind-select'), 'prototype_measured');
    setInput(formatSel, 'csv');
    const loopSignSel = [...pasteArea.closest('details').querySelectorAll('select')].find((s) =>
      [...s.options].some((o) => o.value === '-1'),
    );
    if (loopSignSel) setInput(loopSignSel, '-1');
    setInput(pasteArea, cfg.protoCsvText);
    cur = replies.length;
    await click('sweep-import-paste-btn');
    ev.protoImported = await reply('sweep.curveImported', cur);
    ev.overlayAfterProto = await reply('sweep.overlayResult', cur);

    // Also import a multi-crossover curve (-180 & -540) to verify mod-360 crossovers table
    setInput(testEl('sweep-source-kind-select'), 'L0_analytical');
    setInput(formatSel, 'json');
    if (loopSignSel) setInput(loopSignSel, '1');
    setInput(pasteArea, JSON.stringify(cfg.multiCrossCurve));
    cur = replies.length;
    await click('sweep-import-paste-btn');
    await reply('sweep.curveImported', cur);
    ev.overlayAll = await reply('sweep.overlayResult', cur);

    await until(() => testEl('sweep-curves-table'), 'sweep curves table');
    ev.curvesTableText = testEl('sweep-curves-table').innerText;

    // 4. Toggle Hz <-> rad/s
    cur = replies.length;
    await click('sweep-freq-unit-toggle');
    ev.overlayRadS = await reply('sweep.overlayResult', cur, (p) => p.displayFreqUnit === 'rad/s');
    ev.toggleTextRadS = testEl('sweep-freq-unit-toggle').textContent;

    cur = replies.length;
    await click('sweep-freq-unit-toggle');
    ev.overlayHz = await reply('sweep.overlayResult', cur, (p) => p.displayFreqUnit === 'Hz');
    ev.toggleTextHz = testEl('sweep-freq-unit-toggle').textContent;

    // 5. Verify MissingBand, invalid point markers, invalid table, and crossovers table
    await until(() => testEl('sweep-mag-svg'), 'sweep-mag-svg');
    ev.missingBandCount = findAll('[data-testid="sweep-missing-band"]').length;
    ev.invalidMarkerCount = findAll('[data-testid="sweep-invalid-point"]').length;
    ev.crossoversText = testEl('sweep-crossovers-table')?.innerText || '';
    ev.invalidTableText = testEl('sweep-invalid-table')?.innerText || '';

    // 6. Export JSON / Markdown / HTML comparison reports to disk
    for (const [fmt, outPath] of Object.entries(cfg.reportPaths)) {
      cur = replies.length;
      sendIpc('report.exportComparison', {
        format: fmt,
        outputPath: outPath,
        title: 'A4 V11 WebView2 Comparison Report',
        sweepOverlay: ev.overlayHz,
      });
      ev.reports[fmt] = await reply('report.exported', cur, (p) => p.format === fmt);
    }

    return ev;
  }

  async function runV04(cfg) {
    const ev = {};
    await reply('project.loaded');
    await until(() => rendered?.payload, 'React A3 render');

    // 在工程管理窗口中选择 CB1，打开 C-Block 向导。
    await click('dock-tab-project');
    const chip = await until(
      () => find('[data-component-id="CB1"]'),
      'CB1 元件入口',
    );
    chip.click();
    await click('open-cblock-wizard-btn');
    await until(() => testEl('cblock-wizard-modal'), 'CBlockWizardModal');

    // 1. Untrusted guard blocks compile & debugRun
    ev.untrustedGuardText = testEl('cblock-trust-guard')?.innerText || '';
    ev.untrustedBadgeText = testEl('cblock-trust-badge')?.textContent || '';

    let cur = replies.length;
    await click('cblock-compile-btn');
    ev.untrustedCompile = await reply('cblock.buildResult', cur);
    await until(() => testEl('cblock-build-result'), 'untrusted build result');

    cur = replies.length;
    await click('cblock-debug-run-btn');
    ev.untrustedDebugBuild = await reply('cblock.buildResult', cur);
    ev.untrustedDebugJob = await reply('job.status', cur, (p) => p.status === 'failed');

    // 2. Grant trust -> guard disappears, compile debug (-O0 -g) succeeds with symbols
    cur = replies.length;
    await click('cblock-grant-trust-btn');
    ev.trustGranted = await reply('trust.status', cur, (p) => p.trustGranted === true);
    await until(() => !testEl('cblock-trust-guard'), 'trust guard cleared');

    setInput(testEl('cblock-profile-select'), 'debug');
    cur = replies.length;
    await click('cblock-compile-btn');
    ev.debugCompile = await reply('cblock.buildResult', cur);
    await until(
      () => testEl('cblock-build-result')?.innerText.includes('含调试符号'),
      'debug build result',
    );
    ev.debugBuildText = testEl('cblock-build-result').innerText;

    // 3. Launch symbolic debugRun with pauseForDebugger + breakpoint=5
    setCheckbox(testEl('cblock-pause-debugger-checkbox'), true);
    setInput(testEl('cblock-breakpoints-input'), '5');

    cur = replies.length;
    await click('cblock-debug-run-btn');
    ev.debugRunBuild = await reply(
      'cblock.buildResult',
      cur,
      (p) => p.ok === true && typeof p.workerPid === 'number',
    );
    ev.pausedAtZero = await reply('job.status', cur, (p) => p.status === 'paused' && p.S === 0);
    await until(() => testEl('cblock-force-stop-btn'), 'force stop button');

    // Dwell >10s while paused to verify 10s worker timeout does NOT kill debugger-paused worker
    const beforeDwell = replies.length;
    await new Promise((r) => setTimeout(r, 10800));
    ev.eventsDuringLongPause = replies
      .slice(beforeDwell)
      .filter((m) => m.type === 'job.status')
      .map((m) => m.payload.status);

    // Resume to breakpoint S=5
    cur = replies.length;
    await click('job-resume-btn');
    ev.pausedAtBp = await reply('job.status', cur, (p) => p.status === 'paused' && p.S === 5);

    // Force Stop while paused at breakpoint
    cur = replies.length;
    await click('cblock-force-stop-btn');
    ev.forcedStopJob = await reply('job.status', cur, (p) => p.status === 'cancelled');

    return ev;
  }

  // 由 G3 联合脚本供给本次实际运行的记录，不使用预录的 A4 统计。
  async function runG3(cfg) {
    await reply('project.loaded');
    await until(() => rendered?.payload, '工作台渲染');
    const ev = {};
    await click('tab-batch');
    setInput(await until(() => testEl('batch-path-input'), '批次路径'), cfg.summaryPath);
    let cur = replies.length;
    await click('batch-load-btn');
    ev.batch = await reply('batch.updated', cur);
    if (!ev.batch.allPassed) throw new Error(JSON.stringify(ev.batch.diagnostics));
    ev.ids = await until(() => {
      const rows = findAll('[data-testid="batch-cases-table"] tbody tr');
      return rows.length === 3 && rows.map((r) => r.dataset.caseId);
    }, '三个已计算工况');

    for (const [id, kind] of [['pulse', 'dpt'], ['window', 'replay']]) {
      await click('tab-batch');
      cur = replies.length;
      await click('batch-drill-btn-' + id);
      const result = await reply('l2.result', cur);
      if (result.status !== 'completed') throw new Error(JSON.stringify(result.diagnostics));
      await until(() => testEl(`l2-${kind}-source`)?.dataset.source === 'p4', '器件求解来源');
      const {runId, source, metrics, openLoopReplay, openLoopLabel, dataset} = result;
      ev[id] = {runId, source, metrics, openLoopReplay, openLoopLabel,
                samples: dataset.signals.map((s) => s.samples.length)};
      if (testEl('l2-overlay-scope-btn')) throw new Error('没有对应的 L1 仍允许叠加');
      await click(`l2-${kind}-scope-btn`);
      await until(() => testEl(`l2-${kind}-scope`)?.querySelector('canvas'), '独立器件波形');
    }
    ev.independentBanner = (await until(() => testEl('scope-open-loop-banner'), '独立开环标记')).textContent;
    await click('tab-batch');
    cur = replies.length;
    await click('batch-drill-btn-buck');
    ev.originRunId = (await reply('run.loaded', cur)).runId;
    await click('tab-l2');
    await click('l2-overlay-scope-btn');
    ev.banner = (await until(() => testEl('scope-open-loop-banner'), '开环重放标记')).textContent;

    // 成功后导入失败记录，不能继续展示上一份指标或以样例补齐。
    await click('tab-l2');
    setInput(await until(() => testEl('l2-record-path'), '器件记录路径'), cfg.failedPath);
    cur = replies.length;
    await click('l2-import-window-btn');
    const failed = await reply('l2.result', cur);
    await until(() => testEl('l2-replay-source')?.dataset.status === 'failed', '失败终态');
    ev.failed = {status: failed.status, metrics: failed.metrics, signals: failed.dataset?.signals.length,
                 diagnostic: failed.diagnostics[0]?.code, canOverlay: !!testEl('l2-overlay-scope-btn'),
                 staleWave: !!testEl('l2-replay-scope') || !!testEl('scope-clear-l2-overlay-btn')};

    await click('tab-sweep');
    const area = await until(() => testEl('sweep-paste-textarea'), '扫频导入');
    area.closest('details').open = true;
    setInput(area.parentElement.querySelector('select'), 'json');
    setInput(area, cfg.sweepText);
    cur = replies.length;
    await click('sweep-import-paste-btn');
    const imported = await reply('sweep.curveImported', cur);
    if (!imported.curves?.length) throw new Error(JSON.stringify(imported.diagnostics));
    ev.overlay = await reply('sweep.overlayResult', cur);
    await until(() => testEl('sweep-curves-table'), '频响曲线表');
    cur = replies.length;
    sendIpc('report.exportComparison', {format: 'json', outputPath: cfg.reportPath,
      title: 'G3 批次和频响联合回归', sweepOverlay: ev.overlay, batchSummary: ev.batch});
    await reply('report.exported', cur);
    setInput(area, cfg.limitedText);
    cur = replies.length;
    await click('sweep-import-paste-btn');
    const limited = await reply('sweep.curveImported', cur);
    if (!limited.curves?.length) throw new Error(JSON.stringify(limited.diagnostics));
    const overlay = await reply('sweep.overlayResult', cur);
    await until(() => testEl('sweep-invalid-table'), '限幅频点');
    cur = replies.length;
    sendIpc('report.exportComparison', {format: 'json', outputPath: cfg.limitedPath,
      title: 'G3 限幅缺口复核', sweepOverlay: overlay});
    await reply('report.exported', cur);
    return ev;
  }

  async function main() {
    const cfg = await (await fetch('/config.json')).json();
    let evidence;
    if (cfg.scenario === 'v09') evidence = await runV09(cfg);
    else if (cfg.scenario === 'v10') evidence = await runV10(cfg);
    else if (cfg.scenario === 'v11') evidence = await runV11(cfg);
    else if (cfg.scenario === 'v04') evidence = await runV04(cfg);
    else if (cfg.scenario === 'g3') evidence = await runG3(cfg);
    else throw new Error('Unknown scenario: ' + cfg.scenario);

    await postHttp('/result', { ok: true, evidence });
  }

  main()
    .catch((err) =>
      postHttp('/result', {
        ok: false,
        error: String((err && err.stack) || err),
      }),
    )
    .finally(() => {
      if (rendered) post(rendered);
    });
})();
"""


def run_cli(*args):
    proc = subprocess.run([CLI, *args], capture_output=True, encoding='utf-8', timeout=45)
    if proc.returncode != 0:
        raise AssertionError((proc.returncode, proc.stdout, proc.stderr))
    return json.loads(proc.stdout)


def wired_buck(path: Path, *, fixed=False, model=None, bus=False):
    """以编辑器发布示例为基础，保留完整电气接线和测量计划。"""
    name = 'buck_step.ddec' if fixed else 'closed_loop_buck.ddec'
    doc = json.loads((WIRED / name).read_bytes())
    exp = doc['experiment']
    parts = {c['id']: c for c in doc['components']}
    parts['L1'].update(value=1e-4, initialCurrent=1.)
    for blocks in (exp['controls'], exp['wiring']['components']):
        for block in blocks:
            if block['id'] not in ('Duty', 'LoadStep'):
                continue
            if fixed:
                # L0 在固定占空比、固定阻值和连续导通工作点上建立小信号模型。
                for key in ('source', 'stepTime', 'initialValue', 'finalValue'):
                    block.pop(key, None)
                block.update(type='Constant', value=.5 if block['id'] == 'Duty' else 12.)
            else:
                block.get('source', block).update(initialValue=12., finalValue=6.)
    if model:
        original = json.loads(model.read_bytes())
        doc['projectId'] = original['projectId']
        doc['resources'] = original['resources']
        for part in original['components']:
            if part['id'] not in ('Q1', 'D1'):
                continue
            current = parts[part['id']]
            current.update({k: part[k] for k in ('type', 'model', 'l2Model', 'l2Config') if k in part})
            pins = current.get('l2Config', {}).get('pinMap', {})
            if 'drive' in pins:
                pins['gate'] = pins.pop('drive')
    if bus:
        wiring = exp['wiring']
        wiring['components'].append({'id': 'Vbus', 'type': 'MeasurementProbe'})
        doc['view']['components']['Vbus'] = {'x': 150, 'y': 115, 'rotation': 0}
        next(c for c in wiring['components'] if c['id'] == 'Scope1')['inputCount'] = 3
        for a, pin, b, port in [('Vin', 'p', 'Vbus', 'p'), ('Vin', 'n', 'Vbus', 'n'), ('Vbus', 'out', 'Scope1', 'in3')]:
            wiring['connections'].append({'id': 'w' + str(len(wiring['connections'])),
                                          'from': {'instanceId': a, 'portId': pin},
                                          'to': {'instanceId': b, 'portId': port}})
        exp['observations']['pairs'].append({'p': 'in', 'n': '0'})
        exp['measurementPlan']['channels'].insert(2, 'V["in","0"]')
    path.write_text(json.dumps(doc, ensure_ascii=False, indent=2), encoding='utf-8')
    return path


def make_pfc_formal_run(run_dir: Path, template_p2_dir: Path):
    """Create a valid ddea.run/1 formal run directory with i_ac/pin/pout/ploss
    signals from pfc_10khz_harmonics_waveform.json so run.loadPath computes
    real THD and Energy Breakdown metrics.
    """
    wf = json.loads((A4_FIXTURES / 'v10_pfc_batch/pfc_10khz_harmonics_waveform.json').read_text(encoding='utf-8'))
    snap = json.loads((template_p2_dir / 'snapshot/input.json').read_text(encoding='utf-8'))
    digest = snap['digest']

    run_dir.mkdir(parents=True, exist_ok=True)
    (run_dir / 'snapshot').mkdir(exist_ok=True)
    (run_dir / 'snapshot/input.json').write_text(json.dumps(snap), encoding='utf-8')
    waves = run_dir / 'waves'
    waves.mkdir(exist_ok=True)

    sigs = wf['signals']
    dictionary = {
        'schemaVersion': '1.0',
        'timescale': wf['timescale'],
        'signals': [
            {
                'id': s['id'],
                'name': s['name'],
                'quantity': s['quantity'],
                'unit': s['unit'],
                'kind': s['kind'],
            }
            for s in sigs
        ],
    }
    (waves / 'dictionary.json').write_text(json.dumps(dictionary), encoding='utf-8')

    rows = []
    for sig_idx, s in enumerate(sigs):
        for pt in s['samples']:
            rows.append(struct.pack('<IB3xdd', sig_idx, 0, float(pt['time']), float(pt['value'])))
    payload = b''.join(rows)
    n_samples = len(rows)

    header_wo_crc = (
        b'DDEAWAV1'
        + struct.pack('<IIQQQIIIII', 1, 0, 1, 1, 1, len(sigs), n_samples, zlib.crc32(payload), 0, 0)
    )
    assert len(header_wo_crc) == 60
    block_bytes = header_wo_crc + struct.pack('<I', zlib.crc32(header_wo_crc)) + payload
    (waves / 'block_000001.bin').write_bytes(block_bytes)
    (waves / 'index.json').write_text(
        json.dumps({'schemaVersion': '1.0', 'publishedSeq': 1}),
        encoding='utf-8',
    )
    (run_dir / 'events.jsonl').write_text(
        '{"recordType":"coverage","coveredCommitSeq":1}\n',
        encoding='utf-8',
    )
    (run_dir / 'manifest.json').write_text(
        json.dumps({
            'format': 'ddea.run/1',
            'runId': 'pfc_formal_run',
            'digest': digest,
            'simulated': True,
            'status': 'completed',
            'lastCommitSeq': 1,
            'publishedPrefixSeq': 1,
        }),
        encoding='utf-8',
    )


def serve_and_run(project_path: Path, config_payload: dict, timeout_ms: int = 75000):
    assets = {'/assets/' + p.name: p for p in (UI / 'assets').iterdir() if p.is_file()}
    html = (UI / 'index.html').read_text(encoding='utf-8').replace(
        '<head>',
        '<head><script src="/driver.js"></script>',
    )
    result_box = {}

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            path = urlsplit(self.path).path
            if path == '/':
                data, ctype = html.encode('utf-8'), 'text/html'
            elif path == '/driver.js':
                data, ctype = DRIVER_JS.encode('utf-8'), 'text/javascript'
            elif path == '/config.json':
                data, ctype = json.dumps(config_payload).encode('utf-8'), 'application/json'
            elif path in assets:
                data = assets[path].read_bytes()
                ctype = 'text/css' if path.endswith('.css') else 'text/javascript'
            else:
                return self.send_error(404)
            self.send_response(200)
            self.send_header('Content-Type', f'{ctype}; charset=utf-8')
            self.send_header('Content-Length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_POST(self):
            if self.path != '/result':
                return self.send_error(404)
            length = int(self.headers.get('Content-Length', '0'))
            result_box['result'] = json.loads(self.rfile.read(length).decode('utf-8'))
            self.send_response(204)
            self.end_headers()

    report_path = project_path.parent / f'smoke_{config_payload["scenario"]}.json'
    with ThreadingHTTPServer(('127.0.0.1', 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            proc = subprocess.run(
                [
                    HOST,
                    '--smoke',
                    '--smoke-timeout-ms',
                    str(timeout_ms),
                    '--smoke-report',
                    report_path,
                    '--dev-url',
                    f'http://127.0.0.1:{server.server_port}/',
                    '--project',
                    project_path,
                ],
                timeout=(timeout_ms / 1000.0) + 20.0,
            )
        finally:
            server.shutdown()
            thread.join()

    report = json.loads(report_path.read_text(encoding='utf-8'))
    res = result_box.get('result')
    if proc.returncode != 0 or not report.get('ok') or not res or not res.get('ok'):
        raise AssertionError((proc.returncode, report, res))
    self_user_data = Path(report['userDataDir'])
    if self_user_data.exists():
        raise AssertionError(f'Smoke userDataDir not cleaned up: {self_user_data}')
    return res['evidence']


class WebView2A4(unittest.TestCase):
    def test_v09_model_diff_dpt_and_short_window_l2(self):
        with tempfile.TemporaryDirectory() as work:
            v09_dir = Path(work) / 'v09_model_diff'
            shutil.copytree(A4_FIXTURES / 'v09_model_diff', v09_dir)

            for path in v09_dir.glob('buck_l2_*.ddec'):
                wired_buck(path, model=path)
            coupled_dir = Path(work) / 'v09_coupled'
            coupled_dir.mkdir()
            control = coupled_dir / 'buck_pi.ddea'
            shutil.copy2(A3_FIXTURES / 'v06_buck_coupled/buck_pi.ddea', control)
            shutil.copy2(v09_dir / 'sic_mosfet_1200v.json', coupled_dir / 'sic_mosfet_1200v.json')
            shutil.copy2(v09_dir / 'sic_mosfet_1200v.lib', coupled_dir / 'sic_mosfet_1200v.lib')
            coupled_path = wired_buck(coupled_dir / 'buck_coupled.ddec', bus=True)
            # 以只读方式获取原始 G1 PI 记录，先在临时副本重放，拒绝伪造的门极事件。
            record = os.getenv('DDEA_A4_G1_RECORD')
            self.assertTrue(record, '请设置 DDEA_A4_G1_RECORD 为历史 G2 的 base-circuit 完整记录目录。')
            frozen = Path(work) / 'archive'
            shutil.copytree(Path(record).resolve(strict=True), frozen)
            manifest = json.loads((frozen / 'manifest.json').read_bytes())
            self.assertEqual(manifest['worker']['workload'], 'buck-g1')
            self.assertEqual(manifest['worker']['mode'], 'pi')
            self.assertEqual(manifest['worker']['pi'], {'kp': 0.01, 'ki': 10., 'bias': 0.5})
            self.assertEqual((manifest['S'], manifest['D'], manifest['recordComplete']), (2001, 2001, True))
            legacy_path = Path(work) / 'legacy-g1'
            legacy = run_cli('replay', frozen, '--out', legacy_path)
            self.assertTrue(legacy['ok'] and legacy['simulated'] and legacy['match'], legacy)
            self.assertEqual(legacy['digest'], manifest['digest'])
            coupled_doc = json.loads(coupled_path.read_text(encoding='utf-8'))
            device = next(c for c in coupled_doc['components'] if c['id'] == 'Q1')
            device['type'] = 'Mosfet'
            device['l2Model'] = 'sic_mosfet_1200v.json'
            device['l2Config'] = {
                'subckt': 'SIC_MOS_1200V',
                'pinMap': {'p': 'D', 'gate': 'G', 'n': 'S'},
                'driveRef': 'S',
                'rgOnOhm': 4.7,
                'rgOffOhm': 2.2,
                'vgsOnV': 18.0,
                'vgsOffV': -4.0,
                'tempC': 125.0,
                'parasiticPolicy': 'keep',
            }
            # 与生产模型卡保持一致，L2 描述文件和其实际引用的子电路共同登记。
            coupled_doc['resources'].extend([
                {'relativePath': 'sic_mosfet_1200v.json', 'restricted': False},
                {'relativePath': 'sic_mosfet_1200v.lib', 'restricted': False},
            ])
            coupled_path.write_text(json.dumps(coupled_doc, indent=2), encoding='utf-8')

            self.assertEqual(run_cli('compile', coupled_path, '--target', 'L1')['wiringVersion'], 2)
            valid_path = v09_dir / 'buck_l2_valid.ddec'
            ev = serve_and_run(
                valid_path,
                {
                    'scenario': 'v09',
                    'validFixture': str(valid_path),
                    'runnableFixture': str(coupled_path),
                    'controlFixture': str(control),
                    'g1Record': str(legacy_path),
                    'g1Id': legacy['runId'],
                    'errorFixtures': {
                        'pin_mismatch': str(v09_dir / 'buck_l2_pin_mismatch.ddec'),
                        'missing_driver': str(v09_dir / 'buck_l2_missing_driver.ddec'),
                        'unreadable': str(v09_dir / 'buck_l2_unreadable.ddec'),
                        'folded_conflict': str(v09_dir / 'buck_l2_folded_conflict.ddec'),
                    },
                },
            )

            # Valid V09 diff
            self.assertTrue(ev['validDiff']['ok'], ev['validDiff'])
            self.assertIn('L1/L2 差异校验通过', ev['validBadge'])
            self.assertIn('Q1', ev['validTableText'])
            self.assertIn('D1', ev['validTableText'])
            self.assertIn('SIC_MOS_1200V', ev['validTableText'])

            # All 4 V09 error fixtures
            expected_codes = {
                'pin_mismatch': 'model.pin_mismatch',
                'missing_driver': 'model.missing_driver',
                'unreadable': 'model.unreadable',
                'folded_conflict': 'model.folded_network_conflict',
            }
            for key, code in expected_codes.items():
                entry = ev['diffErrors'][key]
                self.assertFalse(entry['diff']['ok'], entry)
                self.assertIn('L1/L2 差异错误', entry['badge'])
                self.assertIn(code, entry['diagText'])

            # DPT metrics
            dpt = ev['dptResult']
            self.assertTrue(dpt['openLoopReplay'])
            self.assertEqual(dpt['openLoopLabel'], '开环重放（不向 L1 反馈）')
            self.assertAlmostEqual(dpt['metrics']['vdsPeakV'], 485.0, places=4)
            self.assertGreater(dpt['metrics']['dvDtVPerNs'], 1.0)
            self.assertGreater(dpt['metrics']['diDtAPerNs'], 0.1)
            self.assertGreater(dpt['metrics']['eOnJ'], 0.0)
            self.assertGreater(dpt['metrics']['eOffJ'], 0.0)
            self.assertIn('485.00 V', ev['dptMetricsText'])

            def assert_committed_edges(preview, events):
                self.assertEqual(len(preview['gateTransitions']), len(events))
                for actual, committed in zip(preview['gateTransitions'], events):
                    self.assertEqual(actual['time'], committed['time'])
                    self.assertEqual(actual['leftValue'], committed['stateChanges']['left'])
                    self.assertEqual(actual['rightValue'], committed['stateChanges']['right'])
                    self.assertTrue(actual['sidePreserved'])
                    self.assertEqual(actual['side'], 'right')

            # 在带有 L2 器件模型的工程上运行通用 L1，检查实际提交的开关沿和初态。
            self.assertEqual(ev['l1Job']['status'], 'completed')
            self.assertTrue(ev['l1RunLoaded']['isComplete'])
            self.assertEqual(ev['l1RunLoaded']['engine'], 'circuit-l1/1')
            self.assertGreater(len(ev['l1Edges']), 0)
            migrated = ev['migratedPreview']
            self.assertTrue(migrated['openLoopReplay'])
            self.assertEqual(migrated['initialBusVoltageV'], 24.0)
            self.assertGreater(migrated['initialCurrentA'], 0.0)
            self.assertLess(migrated['initialCurrentA'], 2.0)
            assert_committed_edges(migrated, ev['l1Edges'])
            self.assertTrue(ev['migrated']['openLoopReplay'])
            self.assertEqual(ev['migrated']['label'], '开环重放（不向 L1 反馈）')
            measures = ev['migrated']['metrics']
            self.assertGreater(measures['vdsPeakV'], migrated['initialBusVoltageV'])
            for key in ('dvDtVPerNs', 'diDtAPerNs', 'eOnJ', 'eOffJ'):
                self.assertGreater(measures[key], 0.0)
            self.assertEqual(ev['legacy']['engine'], 'buck-g1/1')
            self.assertTrue(ev['legacy']['complete'])

            # Short-window L2 preview & open-loop replay
            preview = ev['shortPreview']
            self.assertTrue(preview['openLoopReplay'])
            self.assertGreater(len(preview['gateTransitions']), 0)
            self.assertEqual(preview['gateTransitions'][0]['side'], 'right')
            assert_committed_edges(preview, ev['legacy']['edges'])

            l2 = ev['shortL2']
            self.assertTrue(l2['openLoopReplay'])
            self.assertEqual(l2['openLoopLabel'], '开环重放（不向 L1 反馈）')
            self.assertGreater(l2['metrics']['vdsPeakV'], preview['initialBusVoltageV'])
            self.assertGreater(l2['metrics']['vdsPeakV'], 12.0)
            self.assertGreater(l2['metrics']['dvDtVPerNs'], 0.0)
            self.assertGreater(l2['metrics']['diDtAPerNs'], 0.0)
            self.assertGreater(l2['metrics']['eOnJ'], 0.0)
            self.assertGreater(l2['metrics']['eOffJ'], 0.0)
            self.assertEqual(ev['openLoopBadge'], '开环重放（不向 L1 反馈）')
            self.assertEqual(ev['scopeOpenLoopBanner'], '开环重放（不向 L1 反馈）')
            self.assertIn('开环重放（不向 L1 反馈）', ev['replayCardText'])

    def test_v10_batch_dashboard_thd_energy_and_async_run(self):
        with tempfile.TemporaryDirectory() as work_str:
            work = Path(work_str)
            v10_dir = work / 'v10_pfc_batch'
            v09_dir = work / 'v09_model_diff'
            a3_dir = work / 'a3'
            shutil.copytree(A4_FIXTURES / 'v10_pfc_batch', v10_dir)
            shutil.copytree(A4_FIXTURES / 'v09_model_diff', v09_dir)
            shutil.copytree(A3_FIXTURES, a3_dir, ignore=shutil.ignore_patterns('.ddea_runs'))
            projected = v09_dir / 'buck_l2_valid.ddec'
            wired_buck(projected, model=projected)
            buck = wired_buck(work / 'v10_buck.ddec')

            # Generate real P2 Buck run dir & real formal PFC run dir (for THD & Energy)
            p2_run = work / 'p2_buck_run'
            recorded = run_cli('run', buck, '--out', p2_run)
            self.assertEqual(recorded['workload'], 'circuit-l1')
            self.assertTrue(recorded['simulated'] and recorded['D'] == recorded['S'] > 0)
            formal_run = work / 'pfc_formal_run'
            make_pfc_formal_run(formal_run, p2_run)

            summary_path = v10_dir / 'pfc_batch_summary.json'
            summary = json.loads(summary_path.read_text(encoding='utf-8'))
            for c in summary['cases']:
                if c['caseId'] == 'case_01_pfc_nominal':
                    c['runDir'] = str(formal_run)
                elif c['caseId'] == 'case_02_pfc_lowline':
                    c['runDir'] = str(p2_run)
            summary_path.write_text(json.dumps(summary, indent=2), encoding='utf-8')

            suite_spec = json.loads((v10_dir / 'pfc_batch_suite.json').read_text(encoding='utf-8'))
            for c in suite_spec['cases']:
                p = Path(c['projectPath'])
                if not p.is_absolute():
                    c['projectPath'] = str((v10_dir / p).resolve())

            ev = serve_and_run(
                buck,
                {
                    'scenario': 'v10',
                    'summaryPath': str(summary_path),
                    'suiteSpec': suite_spec,
                },
            )

            # Strict caseId sorting regardless of input order
            self.assertEqual(
                ev['orderedCaseIds'],
                ['case_01_pfc_nominal', 'case_02_pfc_lowline', 'case_03_fault', 'case_04_follow_on'],
            )
            # Non-green incomplete/failed overall guard
            self.assertEqual(ev['guardAllPassedAttr'], 'false')
            self.assertNotIn('preservation-banner', ev['guardClassName'])
            self.assertIn('未全部通过', ev['guardText'])
            self.assertIn('中位耗时', ev['resourceStatsText'])
            self.assertIn('P95 耗时', ev['resourceStatsText'])

            # Status filter
            self.assertEqual(ev['failedFilteredIds'], ['case_03_fault'])
            self.assertEqual(ev['notExecFilteredIds'], ['case_04_follow_on'])

            # Failed & not_executed 1-click drill-down
            self.assertIn('solver.overcurrent', ev['failedDrillDiagText'])
            self.assertIn('case_03_fault', ev['notExecDrillDiagText'])

            # Formal run drill-down -> THD & Energy Breakdown UI
            self.assertEqual(ev['thdRunLoaded']['runId'], 'pfc_formal_run')
            thd_pct = ev['thdRunLoaded']['metrics']['thd']['i_ac']['thdPercent']
            self.assertAlmostEqual(thd_pct, 5.0, delta=0.05)
            self.assertIn(f'{thd_pct:.3f}%', ev['thdCardText'])
            self.assertIn('50.00 Hz', ev['thdCardText'])
            self.assertIn('cell_average_boxcar', ev['thdCardText'])
            self.assertIn('98.00%', ev['energyCardText'])
            self.assertIn('450.0', ev['energyCardText'])

            # P2 run drill-down
            self.assertEqual(ev['p2RunLoaded']['format'], 'ddea.p2/1')
            self.assertTrue(ev['p2RunLoaded']['isComplete'])
            self.assertEqual(ev['p2RunLoaded']['runId'], recorded['runId'])
            self.assertEqual(ev['p2RunLoaded']['engine'], 'circuit-l1/1')

            # Async batch.run / batch.updated
            self.assertTrue(ev['asyncStarted']['running'])
            fin = ev['asyncFinal']
            self.assertFalse(fin['running'])
            self.assertFalse(fin['allPassed'])
            self.assertEqual(fin['completedCount'], 1)
            self.assertEqual(fin['failedCount'], 1)
            self.assertEqual(fin['notExecutedCount'], 2)
            # 转换成功不代表已经求解，禁止再填入固定统计。
            self.assertEqual(fin['cases'][1]['status'], 'not_executed')
            self.assertIsNone(fin['cases'][1].get('solverStats'))
            self.assertEqual(
                [c['caseId'] for c in fin['cases']],
                [
                    'case_01_pfc_steady',
                    'case_02_buck_l2_projected',
                    'case_03_cblock_fail',
                    'case_04_dep_blocked',
                ],
            )

    def test_v11_sweep_overlay_and_report_export(self):
        with tempfile.TemporaryDirectory() as work_str:
            work = Path(work_str)
            buck = wired_buck(work / 'v11_buck.ddec', fixed=True)
            self.assertEqual(run_cli('compile', buck, '--target', 'L1')['wiringVersion'], 2)
            out_dir = work / 'reports'
            out_dir.mkdir()

            l1_json_text = (A4_FIXTURES / 'v11_sweep/l1_injection.json').read_text(encoding='utf-8')
            proto_csv_text = (A4_FIXTURES / 'v11_sweep/prototype_measured.csv').read_text(
                encoding='utf-8',
            )
            multi_cross = {
                'curveId': 'multi_cross',
                'label': 'Multi-Crossover (-180/-540)',
                'sourceKind': 'L0_analytical',
                'frequencyUnit': 'rad/s',
                'phaseUnit': 'deg',
                'loopSign': 1,
                'points': [
                    {'freq': 10.0, 'magDb': 20.0, 'phase': -90.0},
                    {'freq': 100.0, 'magDb': 0.0, 'phase': -135.0},
                    {'freq': 300.0, 'magDb': -8.0, 'phase': -180.0},
                    {'freq': 1000.0, 'magDb': -18.0, 'phase': -360.0},
                    {'freq': 3000.0, 'magDb': -28.0, 'phase': -540.0},
                    {'freq': 6000.0, 'magDb': -36.0, 'phase': -600.0},
                ],
            }
            report_paths = {
                'json': str(out_dir / 'comparison.json'),
                'markdown': str(out_dir / 'comparison.md'),
                'html': str(out_dir / 'comparison.html'),
            }

            ev = serve_and_run(
                buck,
                {
                    'scenario': 'v11',
                    'l1JsonText': l1_json_text,
                    'protoCsvText': proto_csv_text,
                    'multiCrossCurve': multi_cross,
                    'reportPaths': report_paths,
                },
            )

            self.assertEqual(len(ev['overlayAfterL0']['curves']), 1)
            self.assertEqual(ev['overlayAfterL0']['curves'][0]['sourceKind'], 'L0_analytical')
            self.assertEqual(ev['l1Imported']['curve']['sourceKind'], 'L1_injection')
            self.assertEqual(ev['protoImported']['curve']['sourceKind'], 'prototype_measured')
            self.assertEqual(ev['protoImported']['curve']['loopSign'], -1)
            self.assertEqual(len(ev['overlayAll']['curves']), 4)

            # Provenance badges in table
            self.assertIn('L0 解析', ev['curvesTableText'])
            self.assertIn('L1 注入', ev['curvesTableText'])
            self.assertIn('样机实测', ev['curvesTableText'])

            # Hz <-> rad/s unit toggle accuracy
            self.assertEqual(ev['overlayRadS']['displayFreqUnit'], 'rad/s')
            self.assertIn('rad/s', ev['toggleTextRadS'])
            self.assertEqual(ev['overlayHz']['displayFreqUnit'], 'Hz')
            self.assertIn('Hz', ev['toggleTextHz'])

            # MissingBands, invalid point markers, and mod-360 crossovers table
            self.assertGreater(ev['missingBandCount'], 0)
            self.assertGreaterEqual(ev['invalidMarkerCount'], 4)
            self.assertIn('amplitude_mismatch', ev['invalidTableText'])
            self.assertIn('saturated', ev['invalidTableText'])
            self.assertIn('unlocked', ev['invalidTableText'])
            self.assertIn('mode_changed', ev['invalidTableText'])
            self.assertIn('Multi-Crossover (-180/-540)', ev['crossoversText'])
            self.assertIn('28.00', ev['crossoversText'])

            # Exported JSON / Markdown / HTML reports with provenance on disk
            for fmt, p_str in report_paths.items():
                self.assertEqual(ev['reports'][fmt]['format'], fmt)
                p = Path(p_str)
                self.assertTrue(p.is_file(), p_str)
                content = p.read_text(encoding='utf-8')
                self.assertGreater(len(content), 300)
                self.assertIn('L0_analytical', content)
                self.assertIn('L1_injection', content)
                self.assertIn('prototype_measured', content)
                self.assertIn('amplitude_mismatch', content)

    def test_v04_cblock_build_and_symbolic_debug(self):
        with tempfile.TemporaryDirectory() as work_str:
            proj_dir = Path(work_str) / 'cblock_proj'
            proj_dir.mkdir()

            (proj_dir / 'pi_ctrl.h').write_text(
                '#ifndef PI_CTRL_H\n'
                '#define PI_CTRL_H\n'
                'typedef struct { double kp; } BlockParams;\n'
                'typedef struct { double u; } BlockInputs;\n'
                'typedef struct { double y; } BlockOutputs;\n'
                'typedef struct { double acc; } BlockState;\n'
                'void ddea_init(BlockState *s, const BlockParams *p, BlockOutputs *y);\n'
                'void ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y, BlockState *s, const BlockParams *p);\n'
                'void ddea_terminate(BlockState *s, const BlockParams *p);\n'
                '#endif\n',
                encoding='utf-8',
            )
            (proj_dir / 'pi_ctrl.c').write_text(
                '#include "pi_ctrl.h"\n'
                'void ddea_init(BlockState *s, const BlockParams *p, BlockOutputs *y) { (void)p; s->acc = 0.0; y->y = 0.0; }\n'
                'void ddea_step(double t, double dt, const BlockInputs *u, BlockOutputs *y, BlockState *s, const BlockParams *p) { (void)t; s->acc += u->u * dt; y->y = p->kp * u->u + s->acc; }\n'
                'void ddea_terminate(BlockState *s, const BlockParams *p) { (void)s; (void)p; }\n',
                encoding='utf-8',
            )
            cblock_doc = {
                'schemaVersion': '1.0',
                'interfaceVersion': '1.0',
                'projectId': 'cblock-a4-e2e',
                'kind': 'control',
                'clocks': [{'clockId': 'sample', 'period': 0.001}],
                'ports': [
                    {
                        'portId': 'u',
                        'name': 'U',
                        'direction': 'input',
                        'kind': 'signal',
                        'dtype': 'double',
                        'width': 1,
                        'unit': '1',
                        'clockId': 'sample',
                    },
                    {
                        'portId': 'y',
                        'name': 'Y',
                        'direction': 'output',
                        'kind': 'signal',
                        'dtype': 'double',
                        'width': 1,
                        'unit': '1',
                        'clockId': 'sample',
                        'directInputs': ['u'],
                    },
                ],
                'components': [
                    {
                        'id': 'CB1',
                        'type': 'CBlock',
                        'kp': 2.5,
                        'cblock': {
                            'blockName': 'pi_ctrl',
                            'sources': ['pi_ctrl.c'],
                            'generatedInterface': 'pi_ctrl.h',
                            'params': [{'id': 'kp', 'dtype': 'double', 'width': 1}],
                            'inputs': [{'id': 'u', 'dtype': 'double', 'width': 1}],
                            'outputs': [{'id': 'y', 'dtype': 'double', 'width': 1}],
                            'state': [{'id': 'acc', 'dtype': 'double', 'width': 1}],
                        },
                    }
                ],
            }
            proj_path = proj_dir / 'cblock_debug.ddea'
            proj_path.write_text(json.dumps(cblock_doc, indent=2), encoding='utf-8')

            ev = serve_and_run(
                proj_path,
                {'scenario': 'v04'},
                timeout_ms=80000,
            )

            # Untrusted read-only block
            self.assertIn('trust.denied', ev['untrustedBadgeText'])
            self.assertFalse(ev['untrustedCompile']['ok'])
            self.assertEqual(ev['untrustedCompile']['diagnostics'][0]['code'], 'trust.denied')
            self.assertFalse(ev['untrustedDebugBuild']['ok'])
            self.assertEqual(ev['untrustedDebugJob']['status'], 'failed')
            self.assertEqual(ev['untrustedDebugJob']['diagnostics'][0]['code'], 'trust.denied')

            # Trust granted & debug compile with symbols
            self.assertTrue(ev['trustGranted']['trustGranted'])
            dbg = ev['debugCompile']
            self.assertTrue(dbg['ok'], dbg)
            self.assertEqual(dbg['profile'], 'debug')
            self.assertTrue(dbg['hasDebugSymbols'])
            self.assertTrue(Path(dbg['dllPath']).is_file())
            self.assertTrue(Path(dbg['symbolPath']).is_file())
            self.assertIn('含调试符号', ev['debugBuildText'])

            # Symbolic debugRun -> workerPid reported -> survives >10s pause -> resume to BP=5 -> Force Stop
            self.assertTrue(ev['debugRunBuild']['ok'])
            worker_pid = ev['debugRunBuild']['workerPid']
            self.assertIsInstance(worker_pid, int)
            self.assertGreater(worker_pid, 0)
            self.assertEqual(ev['pausedAtZero']['status'], 'paused')
            self.assertEqual(ev['pausedAtZero']['S'], 0)
            self.assertEqual(ev['pausedAtZero']['workerPid'], worker_pid)
            self.assertEqual(ev['eventsDuringLongPause'], [], 'Worker must stay paused past 10s without timeout')

            self.assertEqual(ev['pausedAtBp']['status'], 'paused')
            self.assertEqual(ev['pausedAtBp']['S'], 5)

            stopped = ev['forcedStopJob']
            self.assertEqual(stopped['status'], 'cancelled')
            self.assertFalse(stopped['isComplete'])
            out_dir = Path(stopped['outDir'])
            manifest = json.loads((out_dir / 'manifest.json').read_text(encoding='utf-8'))
            self.assertEqual(manifest['format'], 'ddea.cblock-debug/1')
            self.assertEqual(manifest['status'], 'cancelled')
            self.assertEqual(manifest['workerPid'], worker_pid)
            self.assertTrue(manifest['hasDebugSymbols'])


if __name__ == '__main__':
    unittest.main()
