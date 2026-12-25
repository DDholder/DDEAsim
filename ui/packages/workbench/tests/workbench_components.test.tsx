import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import { WorkbenchBridge } from '../src/bridge.js';
import { computeLocalTuningFallback, toHostTuningRequest } from '../src/tuningAdapter.js';
import { createDemoControlDocument } from '../src/workbenchState.js';
import { ProbeTreePanel } from '../src/components/ProbeTreePanel.js';
import { InspectorPanel } from '../src/components/InspectorPanel.js';
import { ExternalDiffModal } from '../src/components/ExternalDiffModal.js';
import { CBlockWizardModal, resolveImportHeaderText } from '../src/components/CBlockWizardModal.js';
import { TuningBodePanel } from '../src/components/TuningBodePanel.js';
import { App } from '../src/App.js';

describe('workbench A3 components, IPC bridge, and tuning compiler adapter', () => {
  it('renders App shell in browser fallback mode cleanly', () => {
    const html = renderToStaticMarkup(React.createElement(App));
    expect(html).toContain('DDEAsim 工作台');
    expect(html).toContain('浏览器回退模式');
    expect(html).toContain('控制算法');
    expect(html).toContain('电路原理图');
    expect(html).not.toMatch(/DDEACircuit|DDEAControl|SHM 映射名称/);
    expect(html).not.toContain('Browser Fallback');
  });

  it('compiles control subgraph via @ddea/canvas into Rust TuningAnalyzeRequest and renders Bode SVG', () => {
    const doc = createDemoControlDocument();
    const compiled = toHostTuningRequest(doc, ['PI1', 'PlantL0'], {
      method: 'tustin',
      sampleTimeS: 1e-4,
      prewarpRadS: 1000,
      windowS: 1e-3,
    });

    expect(compiled.request).not.toBeNull();
    expect(compiled.request?.plant).toMatchObject({ kind: 'buckAverage', vin: 24 });
    expect(compiled.request?.controller).toMatchObject({ kind: 'pi', kp: 0.01, ki: 10 });
    expect(compiled.request?.method).toEqual({ kind: 'tustin', prewarpRadS: 1000 });
    expect(compiled.request?.multirate?.rates).toHaveLength(2);

    const result = computeLocalTuningFallback(compiled.request!);
    expect(result.buckOperatingPoint?.ccm).toBe(true);
    expect(result.multirate?.rates[0].triggerCount).toBe(100);
    expect(result.multirate?.rates[1].triggerCount).toBe(5);

    const html = renderToStaticMarkup(
      React.createElement(TuningBodePanel, {
        document: doc,
        selectedIds: ['PI1', 'PlantL0'],
        result,
        onAnalyze: vi.fn(),
      }),
    );
    expect(html).toContain('波特幅频图 (dB)');
    expect(html).toContain('波特相频图 (°)');
    expect(html).toContain('奈奎斯特');
    expect(html).toContain('100.0 kHz');
  });

  it('renders ProbeTree, Inspector, CBlockWizard, and ExternalDiff modals cleanly', () => {
    const probeHtml = renderToStaticMarkup(
      React.createElement(ProbeTreePanel, {
        probeTree: {
          nodeId: '',
          instancePath: '',
          projectId: 'root',
          kind: 'circuit',
          probes: [
            {
              slot: 0,
              probeId: 'p_vout',
              key: 'p_vout',
              name: 'Output Voltage',
              unit: 'V',
              dtype: 'double',
              policy: 'commit',
              side: 'left',
              instancePath: '',
            },
          ],
          children: [
            {
              nodeId: 'left',
              instancePath: 'left',
              projectId: 'pi-tpl',
              kind: 'control',
              probes: [
                {
                  slot: 1,
                  probeId: 'p_duty',
                  key: 'left/p_duty',
                  name: 'Duty',
                  unit: '1',
                  dtype: 'double',
                  policy: 'commit',
                  side: 'right',
                  instancePath: 'left',
                },
              ],
              children: [],
            },
          ],
        },
        selectedProbeKeys: ['p_vout', 'left/p_duty'],
        highlightedProbeKey: 'left/p_duty',
        onToggleProbeKey: vi.fn(),
        onHighlightProbeKey: vi.fn(),
        onRenameRootProbe: vi.fn(),
      }),
    );
    expect(probeHtml).toContain('key=left/p_duty');
    expect(probeHtml).toContain('Output Voltage');

    const doc = createDemoControlDocument();
    doc.instances = [
      {
        instanceId: 'sub_pi',
        targetProjectId: 'buck-pi',
        relativePath: 'buck_pi.ddea',
        interfaceVersion: '1.0',
        fidelity: 'L2',
        overrides: { kp: 0.02 },
      },
    ];
    const inspHtml = renderToStaticMarkup(
      React.createElement(InspectorPanel, {
        document: doc,
        selectedIds: ['sub_pi'],
        onExecuteCommand: vi.fn(),
        onOpenCBlockWizard: vi.fn(),
        onOpenPeerEditor: vi.fn(),
      }),
    );
    expect(inspHtml).toContain('fidelity.unavailable');
    expect(inspHtml).toContain('打开关联工程');
    expect(inspHtml).not.toContain('Open Peer Editor');

    const diffHtml = renderToStaticMarkup(
      React.createElement(ExternalDiffModal, {
        open: true,
        diff: {
          hasChanges: true,
          breaking: true,
          items: [
            {
              source: 'buck_pi.ddea',
              projectId: 'buck-pi',
              kind: 'control',
              changeType: 'modified',
              breaking: true,
              code: 'reference.port_breaking',
              message: 'Port removed',
              migratable: false,
              affectedConnections: [],
            },
          ],
          affectedConnections: [],
        },
        dirtyEditCount: 3,
        overrideCount: 2,
        onRecheck: vi.fn(),
        onClose: vi.fn(),
      }),
    );
    expect(diffHtml).toContain('保留在内存中');
    expect(diffHtml).toContain('reference.port_breaking');

    const cbHtml = renderToStaticMarkup(
      React.createElement(CBlockWizardModal, {
        open: true,
        component: { id: 'CB1', type: 'CBlock' },
        generatedHeader: 'typedef struct { double kp; } BlockParams;',
        pendingDiff: {
          parsedSpec: {
            blockName: 'CB1',
            params: [],
            inputs: [{ id: 'u', dtype: 'double', width: 1 }],
            outputs: [],
            state: [],
          },
          added: [{ section: 'inputs', id: 'u', dtype: 'double', width: 1 }],
          removed: [],
          typeChanged: [],
          widthChanged: [],
          unchanged: [],
        },
        diagnostics: [],
        onGenerateHeader: vi.fn(),
        onImportHeader: vi.fn(),
        onConfirmApply: vi.fn(),
        onClose: vi.fn(),
      }),
    );
    expect(cbHtml).toContain('待确认变更');
    expect(cbHtml).toContain('确认并应用端口至 CB1');
  });

  it('dispatches all A3 host->UI IPC envelopes through WorkbenchBridge', () => {
    const onProjectLoaded = vi.fn();
    const onProjectSaved = vi.fn();
    const onExternalDiff = vi.fn();
    const onCBlockHeaderDiff = vi.fn();
    const onTuningResult = vi.fn();
    const onTrustStatus = vi.fn();
    const onJobStatus = vi.fn();
    const onPeerUnavailable = vi.fn();

    const bridge = new WorkbenchBridge({
      onFixtureLoaded: vi.fn(),
      onFixtureError: vi.fn(),
      onExportCompleted: vi.fn(),
      onExportError: vi.fn(),
      onProjectLoaded,
      onProjectSaved,
      onExternalDiff,
      onCBlockHeaderDiff,
      onTuningResult,
      onTrustStatus,
      onJobStatus,
      onPeerUnavailable,
    });

    const sendEnv = (type: string, payload: unknown) =>
      bridge.dispatchIncoming({
        protocolVersion: '1.0',
        id: 'host-1',
        type,
        payload,
      });

    sendEnv('project.loaded', { sourcePath: 'a.ddec', document: createDemoControlDocument() });
    sendEnv('project.saved', { sourcePath: 'a.ddec', digest: 'abc', viewOnly: false, savedRevision: 1 });
    sendEnv('project.externalDiff', { hasChanges: false, breaking: false, items: [], affectedConnections: [] });
    sendEnv('cblock.headerDiff', { diff: null, diagnostics: [] });
    sendEnv('tuning.result', { continuous: null, discrete: null, discretePoles: [], margins: { continuous: null, discrete: null }, multirate: null, algebraicLoop: null, diagnostics: [] });
    sendEnv('trust.status', { trustGranted: true, pinnedDigest: 'abc', readOnlyReason: null });
    sendEnv('job.status', { runId: 'r1', status: 'paused', S: 5, D: 5, timeS: 0.001, pausedAtCommit: 5, frozenRevision: 1, isComplete: false, outDir: null, diagnostics: [] });
    sendEnv('editor.peerUnavailable', { targetPath: 'sub.ddea', targetKind: 'control', reason: 'disabled' });

    expect(onProjectLoaded).toHaveBeenCalledTimes(1);
    expect(onProjectSaved).toHaveBeenCalledTimes(1);
    expect(onExternalDiff).toHaveBeenCalledTimes(1);
    expect(onCBlockHeaderDiff).toHaveBeenCalledTimes(1);
    expect(onTuningResult).toHaveBeenCalledTimes(1);
    expect(onTrustStatus).toHaveBeenCalledTimes(1);
    expect(onJobStatus).toHaveBeenCalledTimes(1);
    expect(onPeerUnavailable).toHaveBeenCalledTimes(1);
  });

  it('emits Rust PlantModelSpec fields and preserves PI kp (including 0) in algebraicLoop', () => {
    const doc = createDemoControlDocument();
    // Add PID + Buck + PI with kp=0 and an edge into PI1 so algebraicLoop terms are exercised
    doc.components = [
      { id: 'Sum1', type: 'Sum', bias: 1.0 },
      { id: 'PI0', type: 'PI', kp: 0, ki: 10 },
      {
        id: 'PID1',
        type: 'PID',
        kp: 0.25,
        ki: 5,
        kd: 0.01,
        nFilter: 250,
      },
      {
        id: 'Buck1',
        type: 'BuckAveragePlant',
        vin: 24,
        l: 1e-4,
        c: 2.2e-4,
        rLoad: 8,
        duty: 0.5,
        switchingHz: 100_000,
      },
    ];
    doc.connections = [
      {
        id: 'c_sum_pi0',
        from: { instanceId: 'Sum1', portId: 'out' },
        to: { instanceId: 'PI0', portId: 'in' },
      },
    ];

    const compiledZeroKp = toHostTuningRequest(doc, ['Sum1', 'PI0', 'Buck1'], {
      method: 'zoh',
      sampleTimeS: 1e-5,
    });
    expect(compiledZeroKp.request).not.toBeNull();
    expect(compiledZeroKp.request?.plant).toMatchObject({
      kind: 'buckAverage',
      vin: 24,
      rLoad: 8,
      switchingHz: 100_000,
    });
    expect(compiledZeroKp.request?.controller).toMatchObject({
      kind: 'pi',
      kp: 0,
      ki: 10,
    });
    const pi0Eq = compiledZeroKp.request?.algebraicLoop?.find((eq) => eq.id === 'PI0');
    expect(pi0Eq?.terms).toEqual({ Sum1: 0 });

    const compiledPid = toHostTuningRequest(doc, ['PID1', 'Buck1'], {
      method: 'zoh',
      sampleTimeS: 1e-5,
    });
    expect(compiledPid.request?.controller).toEqual({
      kind: 'pid',
      kp: 0.25,
      ki: 5,
      kd: 0.01,
      filterRadS: 250,
    });
  });

  it('passes undefined headerText for empty/whitespace C-Block textarea so host opens file picker', () => {
    expect(resolveImportHeaderText('')).toBeUndefined();
    expect(resolveImportHeaderText('   \n\t  ')).toBeUndefined();
    expect(resolveImportHeaderText('typedef struct { double x; } BlockInputs;')).toBe(
      'typedef struct { double x; } BlockInputs;',
    );

    const posted: unknown[] = [];
    (globalThis as { window?: unknown }).window = {
      chrome: {
        webview: {
          postMessage: (msg: unknown) => posted.push(msg),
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
      });
      bridge.importCBlockHeader(
        { blockName: 'cb', params: [], inputs: [], outputs: [], state: [] },
        resolveImportHeaderText('   '),
      );
      expect(posted).toHaveLength(1);
      const env = posted[0] as { type: string; payload: Record<string, unknown> };
      expect(env.type).toBe('cblock.importHeader');
      expect('headerText' in env.payload).toBe(false);
    } finally {
      delete (globalThis as { window?: unknown }).window;
    }
  });
});
