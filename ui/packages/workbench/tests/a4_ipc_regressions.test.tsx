import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { OPEN_LOOP_REPLAY_LABEL } from '@ddea/scope';
import { BatchPanel } from '../src/components/BatchPanel.js';
import { ModelL2Panel } from '../src/components/ModelL2Panel.js';
import { createDemoCircuitDocument } from '../src/workbenchState.js';
import type { BatchSummary, L2ShortWindowResult } from '../src/bridge.js';

describe('Stage A4 host<->UI IPC error & null-field regressions', () => {
  it('renders BatchPanel when Rust BatchCaseMetrics serializes None fields as JSON null', () => {
    // Matches serde_json output of ddea_app::batch::BatchCaseMetrics for non-PFC waveforms
    // (Option<f64>::None serializes as null, not omitted/undefined).
    const summaryWithNullMetrics = {
      batchId: 'b0-batch-probe',
      title: 'b0-batch-probe',
      running: false,
      totalCases: 1,
      completedCount: 1,
      failedCount: 0,
      cancelledCount: 0,
      notExecutedCount: 0,
      allPassed: true,
      medianElapsedMs: 12,
      p95ElapsedMs: 12,
      maxPeakMemoryBytes: 33554432,
      totalOutputBytes: 4096,
      cases: [
        {
          caseId: 'case_01_b0_buck',
          status: 'completed',
          parameters: {},
          elapsedMs: 12,
          peakMemoryBytes: 33554432,
          outputBytes: 4096,
          metrics: {
            voutMean: 12.00128,
            voutRms: 12.00128,
            thdPercent: null,
            efficiency: null,
            vdsPeakV: null,
            inputEnergyJ: null,
            outputEnergyJ: null,
            explicitLossEnergyJ: null,
            deltaStoredEnergyJ: null,
            balanceResidualJ: null,
            fundamentalAmplitude: null,
            resampleRateHz: null,
            harmonicCount: null,
          },
          diagnostics: [],
        },
      ],
      diagnostics: [],
    } as unknown as BatchSummary;

    const html = renderToStaticMarkup(
      React.createElement(BatchPanel, {
        batchSummary: summaryWithNullMetrics,
        runMeta: null,
        onLoadBatch: vi.fn(),
        onRunBatch: vi.fn(),
        onCancelBatch: vi.fn(),
        onDrillDownCase: vi.fn(),
        onExportReport: vi.fn(),
      }),
    );

    expect(html).toContain('case_01_b0_buck');
    expect(html).toContain('Vout=12.001V');
  });

  it('renders ModelL2Panel without crashing when l2.loadDoublePulse returns an error payload', () => {
    const doc = createDemoCircuitDocument();
    // Matches exact error JSON returned by a4_ops::handle_l2_load_double_pulse
    const dptErrorPayload = {
      runId: 'dpt_error',
      openLoopReplay: true,
      openLoopLabel: OPEN_LOOP_REPLAY_LABEL,
      windowStart: 0,
      windowEnd: 0,
      preRunS: 0,
      convergenceStatus: 'failed',
      modelSource: 'sic_mosfet_1200v.json',
      metrics: {
        vdsSignalId: 'vds',
        idSignalId: 'id',
        vgsSignalId: 'vgs',
        tempC: 125,
        rgOnOhm: 4.7,
        rgOffOhm: 2.2,
        vgsOnV: 18,
        vgsOffV: -4,
        parasiticPolicy: 'keep',
        modelSource: 'sic_mosfet_1200v.json',
      },
      dataset: {
        schemaVersion: '1.0',
        fixtureId: 'dpt_error',
        timescale: { timeUnit: 's', tickSeconds: 1e-9 },
        signals: [],
        events: [],
      },
      diagnostics: [
        {
          severity: 'error',
          code: 'dpt.not_found',
          message: 'Double-Pulse Test waveform fixture not found',
        },
      ],
    } as unknown as L2ShortWindowResult;

    const html = renderToStaticMarkup(
      React.createElement(ModelL2Panel, {
        document: doc,
        modelDiff: null,
        doublePulseResult: dptErrorPayload,
        selectedWindow: null,
        shortWindowPreview: null,
        l2Result: null,
        availableGateSignals: ['duty'],
        onPreviewDiff: vi.fn(),
        onLoadDoublePulse: vi.fn(),
        onPreviewShortWindow: vi.fn(),
        onRunShortWindow: vi.fn(),
        onSelectComponent: vi.fn(),
      }),
    );

    expect(html).toContain('dpt_error');
  });
});
