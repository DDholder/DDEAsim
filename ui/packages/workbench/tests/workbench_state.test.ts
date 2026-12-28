import { describe, expect, it } from 'vitest';
import {
  computeModelDigest,
  createEmptyDocument,
  createUpdateComponentPropsCommand,
  createUpdateOverridesCommand,
} from '@ddea/canvas';
import {
  applyPiTuning,
  applyCanvasCommand,
  applyCBlockSpecConfirmation,
  applyDockLayoutChange,
  applyDraftRestore,
  applyExternalDiff,
  applyJobStatus,
  applyPeerOpened,
  applyPeerUnavailable,
  applyProjectLoaded,
  applyProjectSaved,
  applyProjectTreeValidated,
  applyTrustStatus,
  canApplyPiTuning,
  createBlankWorkspace,
  navigateProject,
  openDraftCopy,
  createInitialWorkbenchState,
  getJobRunReadiness,
  isWorkbenchDirty,
  prepareJobRun,
  flattenProbeTreeItems,
  redoWorkbench,
  resolveDockLayout,
  undoWorkbench,
} from '../src/workbenchState.js';
import { createDemoCircuitDocument, createDemoControlDocument } from './exampleDocuments.js';
import type { ProjectLoadedPayload } from '../src/bridge.js';
import { resolveCircuitDocument } from '../src/measurements.js';
import { scopeInputEdit } from '../src/components/ScopeInputs.js';

function makeLoadedCompositePayload(): ProjectLoadedPayload {
  const doc = resolveCircuitDocument(createDemoCircuitDocument());
  return {
    sourcePath: 'D:/projects/buck/buck_coupled.ddec',
    document: doc,
    tree: {
      rootPath: 'D:/projects/buck/buck_coupled.ddec',
      entryPath: 'D:/projects/buck/buck_coupled.ddec',
      redirectedFromEntry: false,
      nodes: { '': 'buck_coupled.ddec', ctrl_pi: 'buck_pi.ddea' },
      instances: [],
      clocks: [{ clockId: 'sample', period: 1e-5 }],
      contentDigest: computeModelDigest(doc),
    },
    probeTree: {
      nodeId: '',
      instancePath: '',
      projectId: 'buck-coupled',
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
          projectId: 'pi-template',
          kind: 'control',
          probes: [
            {
              slot: 1,
              probeId: 'p_vout',
              key: 'left/p_vout',
              name: 'Output Voltage',
              unit: 'V',
              dtype: 'double',
              policy: 'commit',
              side: 'left',
              instancePath: 'left',
            },
          ],
          children: [],
        },
        {
          nodeId: 'right',
          instancePath: 'right',
          projectId: 'pi-template',
          kind: 'control',
          probes: [
            {
              slot: 2,
              probeId: 'p_vout',
              key: 'right/p_vout',
              name: 'Output Voltage',
              unit: 'V',
              dtype: 'double',
              policy: 'commit',
              side: 'left',
              instancePath: 'right',
            },
          ],
          children: [],
        },
      ],
    },
    normalizedPlan: null,
    trustGranted: false,
    readOnly: true,
    knownDigests: {
      'D:/projects/buck/buck_coupled.ddec': computeModelDigest(doc),
    },
    diagnostics: [],
  };
}

describe('草稿副本与原工程隔离', () => {
  const grant = { trustGranted: true, pinnedDigest: 'native', readOnlyReason: null };
  function trusted() {
    return applyTrustStatus(applyProjectLoaded(createInitialWorkbenchState(), makeLoadedCompositePayload()), grant);
  }

  it('单独打开冲突副本，返回时保持原件历史和路径，授权始终失效', () => {
    const original = applyDockLayoutChange(trusted(), { centerTab: 'tuning' });
    const copy = openDraftCopy(original, createDemoControlDocument());
    expect(copy).toMatchObject({
      projectLoaded: false, surfaceMode: 'control', sourcePath: null, job: { status: 'idle' },
      treeSummary: null, knownDigests: {}, trust: { trustGranted: false, pinnedDigest: null },
    });
    expect(isWorkbenchDirty(copy)).toBe(true);
    expect(getJobRunReadiness(copy).allowed).toBe(false);
    expect(() => prepareJobRun(copy)).toThrow('独立草稿副本');
    const back = copy.draftOrigin!;
    expect(back.history).toBe(original.history);
    expect(back.sourcePath).toBe(original.sourcePath);
    expect(back.trust).toMatchObject({ trustGranted: false, pinnedDigest: null });
    expect(original.trust.trustGranted).toBe(true);
    expect(applyDraftRestore(original, original.history.present).trust.trustGranted).toBe(false);
  });

  it('原件的迟到保存、授权、树校验和作业回执不能修改副本', () => {
    const copy = openDraftCopy(trusted(), createDemoCircuitDocument());
    const payload = makeLoadedCompositePayload();
    expect(applyProjectSaved(copy, {
      sourcePath: 'D:/projects/buck/buck_coupled.ddec', digest: 'late', viewOnly: false, savedRevision: 42,
    })).toBe(copy);
    expect(applyTrustStatus(copy, grant)).toBe(copy);
    expect(applyProjectTreeValidated(copy, {
      valid: true, tree: payload.tree, probeTree: payload.probeTree, normalizedPlan: null, diagnostics: [],
    })).toBe(copy);
    expect(applyJobStatus(copy, {
      runId: 'old', status: 'completed', S: 10, D: 10, timeS: 1, pausedAtCommit: null,
      frozenRevision: 1, isComplete: true, outDir: 'old', diagnostics: [],
    })).toBe(copy);
    const reloaded = applyDraftRestore(copy, structuredClone(copy.history.present));
    expect(reloaded.draftOrigin).toBe(copy.draftOrigin);
    expect(undoWorkbench(reloaded).sourcePath).toBeNull();
    expect(applyTrustStatus(reloaded, grant).trust.trustGranted).toBe(false);
  });

  it('原件外部变更留到返回时处理，切到另一工程不能再返回旧副本', () => {
    const original = trusted();
    const copy = openDraftCopy(original, createDemoControlDocument());
    const diff = { hasChanges: true, breaking: true, affectedConnections: [], items: [] };
    const changed = applyExternalDiff(copy, diff);
    expect(changed.externalDiff).toBeNull();
    expect(changed.draftOrigin?.externalDiff).toEqual(diff);
    expect(changed.draftOrigin?.externalDiffOpen).toBe(true);
    expect(changed.draftOrigin?.history).toBe(original.history);
    const other = { ...makeLoadedCompositePayload(), sourcePath: 'D:/other.ddec' };
    const failed = applyProjectLoaded(changed, { ...other, document: null });
    expect(failed.draftOrigin).toBe(changed.draftOrigin);
    expect(failed.sourcePath).toBeNull();
    for (const next of [applyProjectLoaded(failed, other), navigateProject(failed, other, 'open')]) {
      expect(next.draftOrigin).toBeUndefined();
      expect(next.sourcePath).toBe(other.sourcePath);
      expect(next.trust.trustGranted).toBe(false);
      expect(isWorkbenchDirty(next)).toBe(false);
    }
  });
});

describe('workbenchState A3 invariants', () => {
  it('控制模板不合成工程连线，空白控制图不夹带实例或端口', () => {
    const doc = createDemoControlDocument(false);
    delete doc.connections;
    delete doc.view;
    const state = createInitialWorkbenchState('control', doc);
    expect(state.history.present.connections).toBeUndefined();
    expect(computeModelDigest(state.history.present)).toBe(computeModelDigest(doc));
    expect(prepareJobRun(state).frozenDocument?.connections).toBeUndefined();
    const empty = createBlankWorkspace('control').history.present;
    expect(empty.components ?? []).toEqual([]);
    expect(empty.ports).toEqual([]);
  });

  it('关联导航失败不丢草稿，返回只恢复相同工程的视图和历史，不继承信任', () => {
    const root = makeLoadedCompositePayload();
    const parent = applyDockLayoutChange(navigateProject(createInitialWorkbenchState(), root, 'open'), { leftWidthPx: 296 });
    parent.trust.trustGranted = true;
    parent.selectedIds = ['L1'];
    expect(navigateProject(parent, { ...root, document: null }, 'child')).toBe(parent);
    const child = navigateProject(parent, { ...root, sourcePath: 'sub.ddea', document: createDemoControlDocument(false), tree: null }, 'child');
    expect(child.trust.trustGranted).toBe(false);
    expect(child.sourcePath).toBe('sub.ddea');
    const back = navigateProject(child, root, 'back');
    expect(back.history).toBe(parent.history);
    expect(back.trust.trustGranted).toBe(false);
    expect(back.selectedIds).toEqual(['L1']);
    expect(back.parentProject).toBeUndefined();
    const updated = structuredClone(root);
    updated.document!.components![0].value = 30;
    const changed = navigateProject(child, updated, 'back');
    expect(changed.history).not.toBe(parent.history);
    expect(changed.history.present.components![0].value).toBe(30);
  });

  it('整定按实际控制器实例写入，缺失边界接线时不猜测目标', () => {
    const payload = makeLoadedCompositePayload();
    const doc = payload.document!;
    const controller = doc.instances![0];
    const previous = controller.instanceId;
    controller.instanceId = 'regulator';
    for (const wire of doc.connections!) {
      if (wire.from.instanceId === previous) wire.from.instanceId = controller.instanceId;
      if (wire.to.instanceId === previous) wire.to.instanceId = controller.instanceId;
    }
    const open = () => applyProjectLoaded(createInitialWorkbenchState(), payload);
    const pi = { kp: 0.02, ki: 12, bias: 0.4 };
    expect(applyPiTuning(open(), pi).history.present.instances?.[0]).toMatchObject({
      instanceId: 'regulator', overrides: pi,
    });
    doc.connections = doc.connections!.filter(w => w.to.instanceId !== controller.instanceId);
    expect(canApplyPiTuning(open())).toBe(false);
  });

  it('edits and freezes the resolved root, never the entry or controller template', () => {
    const payload = makeLoadedCompositePayload();
    payload.rootDocument = payload.document;
    payload.document = {
      schemaVersion: '1.0', interfaceVersion: '1.0', kind: 'control', ports: [], projectId: 'entry',
      experimentRoot: { relativePath: 'buck_coupled.ddec', targetProjectId: 'buck-coupled', interfaceVersion: '1.0' },
    };
    payload.sourcePath = 'D:/projects/buck/entry.ddea';
    payload.tree!.entryPath = payload.sourcePath;
    payload.tree!.redirectedFromEntry = true;
    const opened = applyProjectLoaded(createInitialWorkbenchState(), payload);
    expect(opened.sourcePath).toBe(payload.tree!.rootPath);
    expect(opened.surfaceMode).toBe('control');
    expect(opened.entryProjectId).toBe('entry');
    expect(canApplyPiTuning(opened)).toBe(true);
    const pi = { kp: 0.0199, ki: 10, bias: 0.5 };
    const tuned = applyPiTuning(opened, pi);
    expect(tuned.history.modelRevision).toBe(1);
    expect(undoWorkbench(tuned).history.present.instances).toEqual(opened.history.present.instances);
    const run = prepareJobRun(tuned);
    expect(run.frozenDocument.instances?.[0].overrides).toEqual(pi);
    expect(applyPiTuning(run.state, { ...pi, kp: 0 })).toBe(run.state);
    const edited = applyCanvasCommand(run.state, createUpdateComponentPropsCommand('load', { value: 8 }));
    expect(edited.history.present.components?.find(c => c.id === 'load')?.value).toBe(8);
    expect(edited.job.frozenDocument?.components?.find(c => c.id === 'load')?.value).toBe(12);
    expect(payload.rootDocument?.instances?.[0].overrides?.kp).toBe(0.01);
    expect(payload.document.instances).toBeUndefined();
    payload.rootDocument!.pathOverrides = [{ path: 'ctrl_pi', overrides: { kp: 0.015 } }];
    expect(canApplyPiTuning(applyProjectLoaded(opened, payload))).toBe(false);
    expect(applyProjectLoaded(edited, { ...payload, document: null }).sourcePath).toBe(opened.sourcePath);
  });

  it('enforces freeze-on-run and save-during-run without unfreezing active job', () => {
    let state = applyProjectLoaded(createInitialWorkbenchState('circuit'), makeLoadedCompositePayload());
    expect(isWorkbenchDirty(state)).toBe(false);

    // Make an edit before running -> revision 1
    state = applyCanvasCommand(state, createUpdateComponentPropsCommand('load', { value: 6 }));
    expect(state.history.modelRevision).toBe(1);
    expect(isWorkbenchDirty(state)).toBe(true);

    // Start job -> freezes revision 1 and load.value = 6
    const started = prepareJobRun(state);
    state = started.state;
    expect(started.frozenRevision).toBe(1);
    expect(started.frozenDocument.components?.find((c) => c.id === 'load')?.value).toBe(6);

    state = applyJobStatus(state, {
      runId: 'run-42',
      status: 'running',
      S: 10,
      D: 10,
      timeS: 0.001,
      pausedAtCommit: null,
      frozenRevision: 1,
      isComplete: false,
      outDir: 'D:/projects/buck/.ddea_runs/run-42',
      diagnostics: [],
    });

    // User pauses and edits load.value = 24, then saves during paused run!
    state = applyJobStatus(state, {
      runId: 'run-42',
      status: 'paused',
      S: 20,
      D: 20,
      timeS: 0.002,
      pausedAtCommit: 20,
      frozenRevision: 1,
      isComplete: false,
      outDir: 'D:/projects/buck/.ddea_runs/run-42',
      diagnostics: [],
    });
    state = applyCanvasCommand(state, createUpdateComponentPropsCommand('load', { value: 24 }));
    expect(state.history.modelRevision).toBe(2);
    expect(isWorkbenchDirty(state)).toBe(true);

    const newDigest = computeModelDigest(state.history.present);
    state = applyProjectSaved(state, {
      sourcePath: 'D:/projects/buck/buck_coupled.ddec',
      digest: newDigest,
      viewOnly: false,
      savedRevision: 2,
    });

    // Saved revision advanced to 2, dirty cleared, YET active run stays frozen at revision 1 (value=6)!
    expect(state.savedRevision).toBe(2);
    expect(isWorkbenchDirty(state)).toBe(false);
    expect(state.job.status).toBe('paused');
    expect(state.job.frozenRevision).toBe(1);
    expect(state.job.frozenDocument?.components?.find((c) => c.id === 'load')?.value).toBe(6);
  });

  it('isolates dock layout view-only edits from model digest and trust grant', () => {
    let state = applyProjectLoaded(createInitialWorkbenchState('circuit'), makeLoadedCompositePayload());
    state = applyTrustStatus(state, {
      trustGranted: true,
      pinnedDigest: state.savedDigest,
      readOnlyReason: null,
    });

    const digestBefore = computeModelDigest(state.history.present);
    const revBefore = state.history.modelRevision;

    state = applyDockLayoutChange(state, {
      leftOpen: false,
      leftWidthPx: 340,
      centerTab: 'tuning',
      bottomOpen: true,
    });

    expect(resolveDockLayout(state.history.present)).toMatchObject({
      leftOpen: false,
      leftWidthPx: 340,
      centerTab: 'tuning',
      bottomOpen: true,
    });
    expect(computeModelDigest(state.history.present)).toBe(digestBefore);
    expect(state.history.modelRevision).toBe(revBefore);
    expect(state.trust.trustGranted).toBe(true);
  });

  it('保留宿主回传的分层探针标识，用于核对工程加载回执', () => {
    const state = applyProjectLoaded(createInitialWorkbenchState('circuit'), makeLoadedCompositePayload());
    expect(flattenProbeTreeItems(state.probeTree).map(item => item.key)).toEqual(['p_vout', 'left/p_vout', 'right/p_vout']);
  });

  it('减少示波器端口数只移除本机超限接线，可一次撤销和重做', () => {
    const doc = createEmptyDocument('control');
    const a = { id: 'A', type: 'Scope', inputCount: 3 };
    doc.components = [a, { id: 'B', type: 'Scope', inputCount: 3 }, { id: 'src', type: 'Constant', value: 1 }];
    doc.connections = ['A1', 'A2', 'B3', 'A3'].map(id => ({
      id, from: { instanceId: 'src', portId: 'out' }, to: { instanceId: id[0], portId: 'in' + id[1] },
    }));
    const state = createInitialWorkbenchState('control', doc);
    const edit = scopeInputEdit(state.history.present, a, 1)!;
    expect(edit.removed.map(item => item.index)).toEqual([1, 3]);
    const after = applyCanvasCommand(state, edit.command);
    expect(after.history.present.connections?.map(w => w.id)).toEqual(['A1', 'B3']);
    expect(after.history.present.components?.slice(0, 2).map(c => c.inputCount)).toEqual([1, 3]);
    const before = undoWorkbench(after);
    expect(before.history.present).toEqual(state.history.present);
    expect(redoWorkbench(before).history.present).toEqual(after.history.present);
  });

  it('applies C-Block port updates only on explicit confirmation', () => {
    const controlDoc = createDemoControlDocument();
    controlDoc.components = [
      ...(controlDoc.components ?? []),
      {
        id: 'CB1',
        type: 'CBlock',
        cblock: {
          blockName: 'custom_pi',
          params: [{ id: 'kp', dtype: 'double', width: 1 }],
          inputs: [{ id: 'vout', dtype: 'double', width: 1 }],
          outputs: [{ id: 'duty', dtype: 'double', width: 1 }],
          state: [],
        },
      },
    ];

    let state = createInitialWorkbenchState('control', controlDoc);
    const revBefore = state.history.modelRevision;

    // Receive pending diff -> does NOT mutate CB1 yet
    state = {
      ...state,
      cblockWizardComponentId: 'CB1',
      cblockPendingDiff: {
        parsedSpec: {
          blockName: 'custom_pi',
          params: [{ id: 'kp', dtype: 'float', width: 1 }],
          inputs: [
            { id: 'vout', dtype: 'double', width: 1 },
            { id: 'i_l', dtype: 'double', width: 1 },
          ],
          outputs: [{ id: 'duty', dtype: 'double', width: 1 }],
          state: [{ id: 'integ', dtype: 'double', width: 1 }],
        },
        added: [{ section: 'inputs', id: 'i_l', dtype: 'double', width: 1 }],
        removed: [],
        typeChanged: [
          {
            section: 'params',
            id: 'kp',
            oldDtype: 'double',
            newDtype: 'float',
            oldWidth: 1,
            newWidth: 1,
          },
        ],
        widthChanged: [],
        unchanged: [],
      },
    };
    expect(state.history.modelRevision).toBe(revBefore);
    expect(
      state.history.present.components?.find((c) => c.id === 'CB1')?.cblock?.inputs,
    ).toHaveLength(1);

    // Explicit confirmation applies spec + ports
    state = applyCBlockSpecConfirmation(state, 'CB1', state.cblockPendingDiff!.parsedSpec);
    expect(state.history.modelRevision).toBe(revBefore + 1);
    const updatedCb = state.history.present.components?.find((c) => c.id === 'CB1');
    expect(updatedCb?.cblock?.inputs).toHaveLength(2);
    expect(updatedCb?.ports?.map((p) => p.portId)).toEqual(['vout', 'i_l', 'duty']);
    expect(state.cblockWizardComponentId).toBeNull();
  });

  it('preserves unsaved parent edits/overrides on external diff and blocks breaking or L2 runs', () => {
    let state = applyProjectLoaded(createInitialWorkbenchState('circuit'), makeLoadedCompositePayload());

    // Parent edits: override kp and add pathOverride
    state = applyCanvasCommand(
      state,
      createUpdateOverridesCommand('ctrl_pi', { kp: 0.04, ki: 18 }, 'L1'),
    );
    state = {
      ...state,
      history: {
        ...state.history,
        present: {
          ...state.history.present,
          pathOverrides: [{ path: 'ctrl_pi/inner', overrides: { gain: 2.5 } }],
        },
      },
    };

    // External breaking diff arrives
    state = applyExternalDiff(state, {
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
          message: 'Port duty width changed from 1 to 2',
          migratable: false,
          affectedConnections: [
            {
              ownerPath: '',
              index: 1,
              fromInstance: 'ctrl_pi',
              fromPort: 'duty',
              toInstance: 'self',
              toPort: 'duty',
              reason: 'port width changed',
            },
          ],
        },
      ],
      affectedConnections: [
        {
          ownerPath: '',
          index: 1,
          fromInstance: 'ctrl_pi',
          fromPort: 'duty',
          toInstance: 'self',
          toPort: 'duty',
          reason: 'port width changed',
        },
      ],
    });

    expect(state.externalDiffOpen).toBe(true);
    // Unsaved parent edits & pathOverrides remain untouched
    expect(state.history.present.instances?.[0].overrides).toEqual({ kp: 0.04, ki: 18 });
    expect(state.history.present.pathOverrides).toEqual([
      { path: 'ctrl_pi/inner', overrides: { gain: 2.5 } },
    ]);
    // Run is blocked by breaking external diff
    expect(getJobRunReadiness(state).allowed).toBe(false);

    // Clear diff, then test L2 fidelity block
    state = applyExternalDiff(state, {
      hasChanges: false,
      breaking: false,
      items: [],
      affectedConnections: [],
    });
    expect(getJobRunReadiness(state).allowed).toBe(true);

    state = applyCanvasCommand(
      state,
      createUpdateOverridesCommand('ctrl_pi', { kp: 0.04, ki: 18 }, 'L2'),
    );
    const readinessL2 = getJobRunReadiness(state);
    expect(readinessL2.allowed).toBe(false);
    expect(readinessL2.reasons[0]).toContain('L2');
  });

  it('tracks TrustGate read-only default, invalidation on model edit, and peerUnavailable fallback', () => {
    let state = applyProjectLoaded(createInitialWorkbenchState('circuit'), makeLoadedCompositePayload());
    expect(state.trust.trustGranted).toBe(false);

    state = applyTrustStatus(state, {
      trustGranted: true,
      pinnedDigest: state.savedDigest,
      readOnlyReason: null,
    });
    expect(state.trust.trustGranted).toBe(true);

    // Model edit invalidates trust
    state = applyCanvasCommand(state, createUpdateComponentPropsCommand('load', { value: 8 }));
    expect(state.trust.trustGranted).toBe(false);

    // Re-trust then receive trust.denied from job.status
    state = applyTrustStatus(state, {
      trustGranted: true,
      pinnedDigest: 'abc123',
      readOnlyReason: null,
    });
    state = applyJobStatus(state, {
      runId: 'run-denied',
      status: 'failed',
      S: 0,
      D: 0,
      timeS: 0,
      pausedAtCommit: null,
      frozenRevision: 1,
      isComplete: false,
      outDir: null,
      diagnostics: [{ severity: 'error', code: 'trust.denied', message: 'Digest mismatch' }],
    });
    expect(state.trust.trustGranted).toBe(false);

    // Peer unavailable fallback & opened recovery
    state = applyPeerUnavailable(state, {
      targetPath: 'buck_pi.ddea',
      targetKind: 'control',
      reason: 'Single-editor installation (--peer-unavailable)',
      targetSummary: 'buck-pi',
    });
    expect(state.peerFallback?.targetPath).toBe('buck_pi.ddea');

    state = applyPeerOpened(state, 'buck_pi.ddea', 'control');
    expect(state.peerFallback).toBeNull();
    expect(state.peerNotice).toContain('buck_pi.ddea');
  });

  it('handles failed project.loaded with document: null cleanly without crashing', () => {
    const existing = applyProjectLoaded(
      createInitialWorkbenchState('circuit'),
      makeLoadedCompositePayload(),
    );
    const prevDoc = existing.history.present;

    const failed = applyProjectLoaded(existing, {
      sourcePath: 'D:/projects/broken.ddec',
      document: null,
      tree: null,
      probeTree: null,
      normalizedPlan: null,
      trustGranted: false,
      readOnly: true,
      knownDigests: {},
      diagnostics: [
        {
          severity: 'error',
          code: 'project.read_error',
          message: 'Failed to parse project file',
        },
      ],
    });

    expect(failed.history.present).toBe(prevDoc);
    expect(failed.projectDiagnostics).toHaveLength(1);
    expect(failed.projectDiagnostics[0].code).toBe('project.read_error');
    expect(failed.trust.trustGranted).toBe(false);
  });
});
