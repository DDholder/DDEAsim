import type { ReactNode } from 'react';
import type { PcbClient } from './client.js';
import type { DocumentData, Snapshot, Study } from './model.js';

import type { Lab } from './lab.js';

export interface PcbContext {
  lab: Lab;
  client: PcbClient;
  available: boolean;
  document: DocumentData | null;
  study: Study | null;
  activeRun: Snapshot | null;
  selected: string[];
  locate(reference: string, pin?: string): void;
}

export interface PcbExtension {
  id: string;
  title: string;
  render(context: PcbContext): ReactNode;
}

export interface PcbWorkbenchProps {
  client: PcbClient;
  available: boolean;
  active: boolean;
  references: string[];
  selected: string[];
  onLocate(id: string): void;
  extensions?: readonly PcbExtension[];
}
