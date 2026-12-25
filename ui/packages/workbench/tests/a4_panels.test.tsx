import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { OPEN_LOOP_REPLAY_LABEL, OscilloscopeCanvas } from '@ddea/scope';
import { computeModelDigest } from '@ddea/canvas';
import {
  WorkbenchBridge,
  type BatchSummary,
  type ModelDiffReport,
  type RunLoadedMetadata,
  type SweepOverlayResult,
} from '../src/bridge.js';
import {
  applyDockLayoutChange,
  convertTuningResultToSweepCurve,
  createInitialWorkbenchState,
  getJobRunReadiness,
  normalizeBatchSummary,
  sortBatchCasesByCaseId,
} from '../src/workbenchState.js';
import { createDemoCircuitDocument, createDemoControlDocument } from './exampleDocuments.js';
import { computeLocalTuningFallback, toHostTuningRequest } from '../src/tuningAdapter.js';
import { InspectorPanel } from '../src/components/InspectorPanel.js';
import { ModelL2Panel } from '../src/components/ModelL2Panel.js';
import {
  SweepOverlayPanel,
  buildBandAwareSvgPath,
} from '../src/components/SweepOverlayPanel.js';
import { BatchPanel } from '../src/components/BatchPanel.js';
import { CBlockWizardModal } from '../src/components/CBlockWizardModal.js';

describe('Stage A4 workbench panels, scope overlay, and IPC contracts', () => {
  it('renders OscilloscopeCanvas open-loop replay banner when overlaySeries is active', () => {
    const html = renderToStaticMarkup(
      React.createElement(OscilloscopeCanvas, {
        fixtureId: 'b0_buck',
        signals: [
          {
            descriptor: {
              id: 'v_sw',
              name: 'v_sw',
              quantity: 'voltage',
              unit: 'V',
              kind: 'analog',
            },
            samples: [
              { time: 0, side: 'continuous', value: 24 },
              { time: 1e-5, side: 'continuous', value: 0 },
            ],
          },
        ],
        overlaySeries: [
          {
            descriptor: {
              id: 'vds_l2',
              name: 'Vds L2',
              quantity: 'voltage',
              unit: 'V',
              kind: 'analog',
            },
            samples: [
              { time: 0, side: 'continuous', value: 24 },
              { time: 1e-5, side: 'continuous', value: 31.2 },
            ],
          },
        ],
        events: [],
        viewStart: 0,
        viewEnd: 1e-5,
        cursor1: null,
        cursor2: null,
        activeCursor: 1,
        selectionMode: 'window',
        selectedWindow: { startTime: 2e-6, endTime: 5e-6 },
        onViewChange: vi.fn(),
        onCursorChange: vi.fn(),
        onWindowSelect: vi.fn(),
      }),
    );

    expect(html).toContain('data-testid="scope-open-loop-banner"');
    expect(html).toContain(OPEN_LOOP_REPLAY_LABEL);
    expect(html).toContain('col-resize');
  });

  it('renders L2 model binding controls on Switch in InspectorPanel and keeps view digest isolated', () => {
    const doc = createDemoCircuitDocument();
    doc.components![1] = {
      ...doc.components![1],
      l2Model: 'sic_mosfet_1200v.model.json',
      l2Config: {
        subckt: 'SIC_MOS_1200V',
        driveRef: 'S',
        rgOnOhm: 4.7,
        rgOffOhm: 2.2,
        vgsOnV: 18,
        vgsOffV: -4,
        tempC: 125,
        parasiticPolicy: 'keep',
        pinMap: { p: 'D', n: 'S', drive: 'G' },
      },
    };

    const html = renderToStaticMarkup(
      React.createElement(InspectorPanel, {
        document: doc,
        selectedIds: ['Q1'],
        onExecuteCommand: vi.fn(),
        onOpenCBlockWizard: vi.fn(),
        onOpenPeerEditor: vi.fn(),
        onPreviewModelDiff: vi.fn(),
      }),
    );

    expect(html).toContain('data-testid="inspector-l2-binding"');
    expect(html).toContain('sic_mosfet_1200v.model.json');
    expect(html).toContain('SIC_MOS_1200V');
    expect(html).toContain('data-testid="inspector-preview-l2-diff-btn"');

    // Switching dock centerTab to l2/sweep/batch must NOT mutate canonical model digest
    let state = createInitialWorkbenchState('circuit', doc);
    const d0 = computeModelDigest(state.history.present);
    for (const tab of ['l2', 'sweep', 'batch'] as const) {
      state = applyDockLayoutChange(state, { centerTab: tab });
      expect(computeModelDigest(state.history.present)).toBe(d0);
    }

    // Instance fidelity L2 still blocks run readiness
    const l2InstDoc = createDemoCircuitDocument();
    l2InstDoc.instances![0].fidelity = 'L2';
    const blocked = getJobRunReadiness(createInitialWorkbenchState('circuit', l2InstDoc));
    expect(blocked.allowed).toBe(false);
    expect(blocked.reasons[0]).toContain('L2');
  });

  it('renders ModelL2Panel with diff table, diagnostics, DPT metrics, and open-loop short-window replay', () => {
    const doc = createDemoCircuitDocument();
    const modelDiff: ModelDiffReport = {
      ok: false,
      projectRoot: 'D:/proj',
      items: [
        {
          componentId: 'Q1',
          componentType: 'Switch',
          l1Model: 'buck-model.json',
          l2ModelId: 'sic_mosfet_1200v',
          subcktName: 'SIC_MOS_1200V',
          tempC: 125,
          rgOnOhm: 4.7,
          rgOffOhm: 2.2,
          vgsOnV: 18,
          vgsOffV: -4,
          driveRef: 'S',
          parasiticPolicy: 'short',
          pinMapping: { p: 'D', n: 'S', drive: 'G' },
          foldedNodes: ['D-S short'],
          status: 'error',
          diagnostics: [
            {
              severity: 'error',
              code: 'model.folded_network_conflict',
              componentId: 'Q1',
              message: 'Shorting parasitics bridges distinct nets in and sw.',
              suggestion: 'Switch parasiticPolicy to keep.',
            },
          ],
        },
      ],
      netlistPreview: 'XQ1 in duty sw SIC_MOS_1200V',
      diagnostics: [],
    };

    const html = renderToStaticMarkup(
      React.createElement(ModelL2Panel, {
        document: doc,
        modelDiff,
        doublePulseResult: {
          runId: 'dpt-1',
          openLoopReplay: true,
          openLoopLabel: OPEN_LOOP_REPLAY_LABEL,
          windowStart: 0,
          windowEnd: 5e-6,
          preRunS: 1e-6,
          convergenceStatus: 'converged',
          modelSource: 'sic_mosfet_1200v.model.json',
          metrics: {
            vdsPeakV: 485.4,
            dvDtVPerNs: 28.6,
            diDtAPerNs: 1.92,
            eOnJ: 4.12e-4,
            eOffJ: 2.35e-4,
            tempC: 125,
            rgOnOhm: 4.7,
            rgOffOhm: 2.2,
            vgsOnV: 18,
            vgsOffV: -4,
            tOnWindow: [1e-6, 1.4e-6],
            tOffWindow: [3e-6, 3.3e-6],
            parasiticPolicy: 'keep',
            modelSource: 'sic_mosfet_1200v.model.json',
          },
          dataset: {
            schemaVersion: '1.0',
            fixtureId: 'dpt-1',
            timescale: { timeUnit: 's', tickSeconds: 1e-9 },
            signals: [],
            events: [],
          },
          diagnostics: [],
        },
        selectedWindow: { startTime: 1e-5, endTime: 1.5e-5 },
        shortWindowPreview: {
          startTime: 1e-5,
          endTime: 1.5e-5,
          durationS: 5e-6,
          gateTransitions: [{ time: 1.1e-5, side: 'right', fromLevel: 0, toLevel: 1 }],
          initialBusVoltageV: 24,
          initialCurrentA: 2.1,
          initialGateLevel: 0,
          preRunS: 1e-6,
          openLoopReplay: true,
          diagnostics: [],
        },
        l2Result: {
          runId: 'l2-sw-1',
          openLoopReplay: true,
          openLoopLabel: OPEN_LOOP_REPLAY_LABEL,
          windowStart: 1e-5,
          windowEnd: 1.5e-5,
          preRunS: 1e-6,
          convergenceStatus: 'converged',
          modelSource: 'sic_mosfet_1200v.model.json',
          metrics: {
            vdsPeakV: 32.8,
            dvDtVPerNs: 12.1,
            diDtAPerNs: 0.85,
            eOnJ: 1.2e-5,
            eOffJ: 0.8e-5,
            tempC: 125,
            rgOnOhm: 4.7,
            rgOffOhm: 2.2,
            vgsOnV: 18,
            vgsOffV: -4,
            tOnWindow: [1.1e-5, 1.12e-5],
            tOffWindow: [1.3e-5, 1.32e-5],
            parasiticPolicy: 'keep',
            modelSource: 'sic_mosfet_1200v.model.json',
          },
          dataset: {
            schemaVersion: '1.0',
            fixtureId: 'l2-sw-1',
            timescale: { timeUnit: 's', tickSeconds: 1e-9 },
            signals: [],
            events: [],
          },
          diagnostics: [],
        },
        availableGateSignals: ['duty', 'v_sw'],
        onPreviewDiff: vi.fn(),
        onLoadDoublePulse: vi.fn(),
        onPreviewShortWindow: vi.fn(),
        onRunShortWindow: vi.fn(),
        onSelectComponent: vi.fn(),
      }),
    );

    expect(html).toContain('model.folded_network_conflict');
    expect(html).toContain('XQ1 in duty sw SIC_MOS_1200V');
    expect(html).toContain('485.40 V');
    expect(html).toContain('28.600 V/ns');
    expect(html).toContain('32.80 V');
    expect(html).toContain(OPEN_LOOP_REPLAY_LABEL);
    expect(html).toContain('data-testid="l2-open-loop-badge"');
    expect(html).not.toContain('L1/L2 DIFF OK');
    expect(html).toContain('L1/L2 差异错误');
  });

  it('breaks SweepOverlay SVG paths across MissingBands and invalid points, and converts L0 tuning curves', () => {
    const path = buildBandAwareSvgPath(
      [
        { omegaRadS: 100, freqHz: 15.9, magDb: 20, phaseDeg: -45, valid: true, bandIndex: 0 },
        { omegaRadS: 200, freqHz: 31.8, magDb: 14, phaseDeg: -60, valid: true, bandIndex: 0 },
        {
          omegaRadS: 500,
          freqHz: 79.6,
          magDb: 6,
          phaseDeg: -95,
          valid: false,
          invalidReason: 'saturated',
        },
        { omegaRadS: 2000, freqHz: 318.3, magDb: -2, phaseDeg: -135, valid: true, bandIndex: 1 },
        { omegaRadS: 4000, freqHz: 636.6, magDb: -8, phaseDeg: -160, valid: true, bandIndex: 1 },
      ],
      [{ startRadS: 300, endRadS: 1500, reason: 'gap' }],
      (w) => Math.log10(w) * 100,
      (p) => 100 - p.phaseDeg,
    );
    // Must contain two separate M commands (one per contiguous band), NEVER an L across the gap!
    const moveCount = (path.match(/M/g) ?? []).length;
    expect(moveCount).toBe(2);

    const doc = createDemoControlDocument();
    const compiled = toHostTuningRequest(doc, ['PI1', 'PlantL0'], {
      method: 'zoh',
      sampleTimeS: 1e-4,
    });
    const tuningRes = computeLocalTuningFallback(compiled.request!);
    const l0Curve = convertTuningResultToSweepCurve(tuningRes, 'continuous');
    expect(l0Curve).not.toBeNull();
    expect(l0Curve?.sourceKind).toBe('L0_analytical');
    expect(l0Curve?.points.length).toBeGreaterThan(10);

    const overlay: SweepOverlayResult = {
      ok: true,
      displayFreqUnit: 'Hz',
      diagnostics: [],
      curves: [
        {
          curveId: 'lab_vna',
          label: 'Prototype Lab VNA',
          sourceKind: 'prototype_measured',
          points: [
            { omegaRadS: 100, freqHz: 15.9, magDb: 20, phaseDeg: -45, valid: true, bandIndex: 0 },
            { omegaRadS: 3000, freqHz: 477.5, magDb: -4, phaseDeg: -130, valid: true, bandIndex: 1 },
          ],
          missingBands: [{ startRadS: 200, endRadS: 2000, reason: 'unlocked' }],
          crossovers: [
            {
              kind: 'gain',
              omegaRadS: 1800,
              freqHz: 286.5,
              phaseMarginDeg: 54.2,
              gainMarginDb: null,
            },
          ],
          invalidPoints: [
            {
              omegaRadS: 600,
              freqHz: 95.5,
              magDb: 3,
              phaseDeg: -90,
              valid: false,
              invalidReason: 'amplitude_mismatch',
            },
          ],
        },
      ],
    };

    const html = renderToStaticMarkup(
      React.createElement(SweepOverlayPanel, {
        curves: [l0Curve!],
        overlayResult: overlay,
        importDiagnostics: [],
        tuningResult: tuningRes,
        onImportCurve: vi.fn(),
        onImportL0FromTuning: vi.fn(),
        onRemoveCurve: vi.fn(),
        onAnalyzeOverlay: vi.fn(),
        onExportReport: vi.fn(),
      }),
    );

    expect(html).toContain('data-testid="sweep-missing-band"');
    expect(html).toContain('data-testid="sweep-invalid-point"');
    expect(html).toContain('amplitude_mismatch');
    expect(html).toContain('54.20');
    expect(html).toContain('样机实测');
    expect(html).not.toContain('Prototype Measured');
  });

  it('sorts BatchPanel by caseId, enforces incomplete guard, and renders THD & Energy Breakdown', () => {
    const unsorted: BatchSummary = {
      batchId: 'v10_pfc',
      totalCases: 3,
      completedCount: 1,
      failedCount: 1,
      cancelledCount: 0,
      notExecutedCount: 1,
      allPassed: true, // Intentionally wrong input -> normalizeBatchSummary must guard to false!
      medianElapsedMs: 120,
      p95ElapsedMs: 240,
      maxPeakMemoryBytes: 64 * 1024 * 1024,
      totalOutputBytes: 512 * 1024,
      cases: [
        {
          caseId: 'case_03_dep',
          status: 'not_executed',
          notExecutedReason: 'upstream case_02_fail failed',
          dependsOnCaseId: 'case_02_fail',
          parameters: { vin: 110 },
          elapsedMs: 0,
          peakMemoryBytes: 0,
          outputBytes: 0,
          diagnostics: [],
        },
        {
          caseId: 'case_01_nom',
          status: 'completed',
          parameters: { vin: 220 },
          seed: 7,
          runDir: 'D:/runs/case_01_nom',
          elapsedMs: 120,
          peakMemoryBytes: 64 * 1024 * 1024,
          outputBytes: 512 * 1024,
          metrics: { voutMean: 400.1, thdPercent: 2.34, efficiency: 0.972 },
          diagnostics: [],
        },
        {
          caseId: 'case_02_fail',
          status: 'failed',
          parameters: { vin: 90 },
          elapsedMs: 240,
          peakMemoryBytes: 48 * 1024 * 1024,
          outputBytes: 128 * 1024,
          diagnostics: [{ severity: 'error', code: 'solver.diverged', message: 'Step rejected' }],
        },
      ],
    };

    const sorted = sortBatchCasesByCaseId(unsorted.cases);
    expect(sorted.map((c) => c.caseId)).toEqual(['case_01_nom', 'case_02_fail', 'case_03_dep']);
    const normalized = normalizeBatchSummary(unsorted);
    expect(normalized.allPassed).toBe(false);

    const runMeta: RunLoadedMetadata = {
      runId: 'case_01_nom',
      format: 'ddea.run/2',
      sourcePath: 'D:/runs/case_01_nom',
      status: 'completed',
      isComplete: true,
      verifiedPrefixD: 1000,
      lastCommitS: 1000,
      hasGap: false,
      diagnostics: [],
      envelopeMode: 'shared_buffer',
      metrics: {
        thd: {
          i_in: {
            fundamentalHz: 50,
            steadyStartTime: 0.1,
            windowStart: 0.1,
            windowEnd: 0.3,
            cycleCount: 10,
            minHarmonic: 2,
            maxHarmonic: 40,
            resampleRateHz: 20000,
            resampleCount: 4000,
            antialiasStrategy: 'cell_average_boxcar',
            dcOffset: 0.001,
            fundamentalRms: 5.0,
            fundamentalAmplitude: 7.071,
            thdRatio: 0.0234,
            thdPercent: 2.34,
            harmonicRms: { '3': 0.09, '5': 0.06 },
          },
        },
        energyBreakdown: {
          windowStart: 0.1,
          windowEnd: 0.3,
          inputEnergyJ: 200.0,
          outputEnergyJ: 194.4,
          explicitLossEnergyJ: 5.5,
          storedEnergyStartJ: 10.0,
          storedEnergyEndJ: 10.1,
          deltaStoredEnergyJ: 0.1,
          balanceResidualJ: 0.0,
          efficiency: 0.972,
        },
      },
    };

    const html = renderToStaticMarkup(
      React.createElement(BatchPanel, {
        batchSummary: unsorted,
        runMeta,
        onLoadBatch: vi.fn(),
        onRunBatch: vi.fn(),
        onCancelBatch: vi.fn(),
        onDrillDownCase: vi.fn(),
        onExportReport: vi.fn(),
      }),
    );

    expect(html).toContain('data-all-passed="false"');
    expect(html).toContain('未全部通过');
    expect(html).not.toContain('NOT ALL PASSED');
    expect(html).toContain('case_01_nom');
    expect(html).toContain('case_02_fail');
    expect(html).toContain('case_03_dep');
    // Check strict caseId DOM order
    expect(html.indexOf('case_01_nom')).toBeLessThan(html.indexOf('case_02_fail'));
    expect(html.indexOf('case_02_fail')).toBeLessThan(html.indexOf('case_03_dep'));
    expect(html).toContain('data-testid="thd-energy-panel"');
    expect(html).toContain('2.340%');
    expect(html).toContain('cell_average_boxcar');
    expect(html).toContain('97.20%');
  });

  it('renders CBlockWizardModal controlled build/debug UI with TrustGate guard and Force Stop', () => {
    const html = renderToStaticMarkup(
      React.createElement(CBlockWizardModal, {
        open: true,
        component: {
          id: 'CB1',
          type: 'CBlock',
          cblock: {
            blockName: 'custom_pi',
            params: [],
            inputs: [{ id: 'u', dtype: 'double', width: 1 }],
            outputs: [{ id: 'y', dtype: 'double', width: 1 }],
            state: [],
            sources: ['src/custom_pi.c'],
          },
        },
        generatedHeader: '',
        pendingDiff: null,
        diagnostics: [],
        trustGranted: false,
        buildResult: {
          ok: true,
          profile: 'debug',
          toolchain: 'clang',
          dllPath: 'D:/build/custom_pi.dll',
          symbolPath: 'D:/build/custom_pi.pdb',
          hasDebugSymbols: true,
          workerPid: 4242,
          diagnostics: [],
        },
        activeJobRunId: 'cblk-99',
        activeJobStatus: 'paused',
        onGenerateHeader: vi.fn(),
        onImportHeader: vi.fn(),
        onConfirmApply: vi.fn(),
        onGrantTrust: vi.fn(),
        onCompileCBlock: vi.fn(),
        onDebugRunCBlock: vi.fn(),
        onForceStop: vi.fn(),
        onClose: vi.fn(),
      }),
    );

    expect(html).toContain('data-testid="cblock-trust-guard"');
    expect(html).toContain('trust.denied');
    expect(html).toContain('data-testid="cblock-compile-btn"');
    expect(html).toContain('data-testid="cblock-debug-run-btn"');
    expect(html).toContain('data-testid="cblock-force-stop-btn"');
    expect(html).toContain('pid=4242');
    expect(html).toContain('custom_pi.pdb');
  });

  it('dispatches all Stage A4 host<->UI IPC envelopes through WorkbenchBridge', () => {
    const onModelDiffResult = vi.fn();
    const onL2ShortWindowPreview = vi.fn();
    const onL2Result = vi.fn();
    const onSweepCurveImported = vi.fn();
    const onSweepOverlayResult = vi.fn();
    const onBatchUpdated = vi.fn();
    const onReportExported = vi.fn();
    const onReportError = vi.fn();
    const onCBlockBuildResult = vi.fn();

    const posted: Array<{ type: string; payload: unknown }> = [];
    (globalThis as { window?: unknown }).window = {
      chrome: {
        webview: {
          postMessage: (msg: { type: string; payload: unknown }) => posted.push(msg),
          addEventListener: vi.fn(),
          removeEventListener: vi.fn(),
        },
      },
    };

    try {
      const bridge = new WorkbenchBridge({
        onFixtureLoaded: vi.fn(),
        onFixtureError: vi.fn(),
        onExportCompleted: vi.fn(),
        onExportError: vi.fn(),
        onModelDiffResult,
        onL2ShortWindowPreview,
        onL2Result,
        onSweepCurveImported,
        onSweepOverlayResult,
        onBatchUpdated,
        onReportExported,
        onReportError,
        onCBlockBuildResult,
      });

      const doc = createDemoCircuitDocument();
      bridge.previewModelDiff({ path: 'buck.ddec', document: doc });
      bridge.previewShortWindow({ startTime: 1e-5, endTime: 2e-5 });
      bridge.runShortWindow({ startTime: 1e-5, endTime: 2e-5 });
      bridge.loadDoublePulse({ componentId: 'Q1' });
      bridge.importSweepCurve({ sourceKind: 'prototype_measured', contentText: 'freq,mag_db,phase_deg\n100,0,-45', format: 'csv' });
      bridge.analyzeSweepOverlay({ curves: [] });
      bridge.loadBatch('suite.json');
      bridge.runBatch({ cases: [{ caseId: 'c1', projectPath: 'a.ddec' }] });
      bridge.cancelBatch('b1');
      bridge.exportComparisonReport({ format: 'markdown' });
      bridge.compileCBlock({
        document: doc,
        componentId: 'CB1',
        config: { sources: ['a.c'], includeDirs: [], defines: [], extraOptions: [], toolchain: 'auto', profile: 'debug' },
      });
      bridge.debugRunCBlock({
        document: doc,
        componentId: 'CB1',
        config: { sources: ['a.c'], includeDirs: [], defines: [], extraOptions: [], toolchain: 'auto', profile: 'debug' },
        pauseForDebugger: true,
        breakpoints: [10],
      });

      expect(posted.map((m) => m.type)).toEqual([
        'model.previewDiff',
        'l2.previewShortWindow',
        'l2.runShortWindow',
        'l2.loadDoublePulse',
        'sweep.importCurve',
        'sweep.analyzeOverlay',
        'batch.load',
        'batch.run',
        'batch.cancel',
        'report.exportComparison',
        'cblock.compile',
        'cblock.debugRun',
      ]);

      const sendEnv = (type: string, payload: unknown) =>
        bridge.dispatchIncoming({ protocolVersion: '1.0', id: 'h-1', type, payload });

      sendEnv('model.diffResult', { ok: true, items: [], netlistPreview: '', diagnostics: [] });
      sendEnv('l2.shortWindowPreview', {
        startTime: 0,
        endTime: 1e-5,
        durationS: 1e-5,
        gateTransitions: [],
        initialBusVoltageV: 24,
        initialCurrentA: 1,
        initialGateLevel: 0,
        preRunS: 1e-6,
        openLoopReplay: true,
        diagnostics: [],
      });
      sendEnv('l2.result', {
        runId: 'sw-1',
        openLoopReplay: true,
        windowStart: 0,
        windowEnd: 1e-5,
        preRunS: 1e-6,
        convergenceStatus: 'converged',
        modelSource: 'm.lib',
        metrics: {
          vdsPeakV: 30,
          dvDtVPerNs: 5,
          diDtAPerNs: 1,
          eOnJ: 1e-5,
          eOffJ: 1e-5,
          tempC: 25,
          rgOnOhm: 4.7,
          rgOffOhm: 2.2,
          vgsOnV: 18,
          vgsOffV: -4,
          tOnWindow: [0, 1e-6],
          tOffWindow: [2e-6, 3e-6],
          parasiticPolicy: 'keep',
          modelSource: 'm.lib',
        },
        dataset: { fixtureId: 'sw-1', signals: [], events: [] },
        diagnostics: [],
      });
      sendEnv('sweep.curveImported', { diagnostics: [] });
      sendEnv('sweep.overlayResult', { ok: true, curves: [], diagnostics: [] });
      sendEnv('batch.updated', {
        totalCases: 0,
        completedCount: 0,
        failedCount: 0,
        cancelledCount: 0,
        notExecutedCount: 0,
        allPassed: false,
        medianElapsedMs: 0,
        p95ElapsedMs: 0,
        maxPeakMemoryBytes: 0,
        totalOutputBytes: 0,
        cases: [],
      });
      sendEnv('report.exported', { format: 'markdown', outputPath: 'rep.md' });
      sendEnv('report.error', { message: 'disk full' });
      sendEnv('cblock.buildResult', {
        ok: true,
        profile: 'debug',
        toolchain: 'clang',
        hasDebugSymbols: true,
        diagnostics: [],
      });

      expect(onModelDiffResult).toHaveBeenCalledTimes(1);
      expect(onL2ShortWindowPreview).toHaveBeenCalledTimes(1);
      expect(onL2Result).toHaveBeenCalledTimes(1);
      expect(onL2Result.mock.calls[0][0].openLoopLabel).toBe(OPEN_LOOP_REPLAY_LABEL);
      expect(onSweepCurveImported).toHaveBeenCalledTimes(1);
      expect(onSweepOverlayResult).toHaveBeenCalledTimes(1);
      expect(onBatchUpdated).toHaveBeenCalledTimes(1);
      expect(onReportExported).toHaveBeenCalledTimes(1);
      expect(onReportError).toHaveBeenCalledTimes(1);
      expect(onCBlockBuildResult).toHaveBeenCalledTimes(1);
    } finally {
      delete (globalThis as { window?: unknown }).window;
    }
  });
});
