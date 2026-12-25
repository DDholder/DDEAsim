import type { Board, Diagnostic, DocumentData, Point, Port, Study } from './model.js';

export type Group='replay'|'buck'|'load'|'thermal'|'parasitics'|'dpt'|'pdn'|'emi';
export const groupName:Record<Group,string>={buck:'双相联算',thermal:'热与电热',load:'负载实测',parasitics:'寄生提取',dpt:'双脉冲',replay:'L1 重放',pdn:'电源完整性',emi:'传导 EMI'};
export const presets:Record<Group,[string,string][]>={
  replay:[['replay','L1 提交窗口']],
  buck:[['buck','双相 Buck · 开环'],['closed-loop','双相 Buck · 闭环']],
  load:[['load','EKA 整机负载表']],
  thermal:[['thermal','稳态温升'],['transient','瞬态热 · 单向'],['feedback','双向电热反馈']],
  parasitics:[['parasitics-quick','原板 · 快速'],['relocated-quick','移动 C103 · 快速'],['parasitics','换流回路 · 原板'],['relocated','换流回路 · 移动 C103']],
  dpt:[['dpt-quick','原板双脉冲 · 快速'],['dpt-relocated-quick','移动 C103 双脉冲 · 快速'],['dpt','原板 · 三组双脉冲'],['dpt-relocated','移动 C103 · 三组双脉冲']],
  emi:[['emi','J1 双线 · 无滤波器'],['emi-filtered','J1 双线 · 外置滤波']],
  pdn:[['pdn-quick','C106 在位 · 快速'],['pdn-removed-quick','移除 C106 · 快速'],['pdn','输出去耦 · C106 在位'],['pdn-removed','输出去耦 · 移除 C106']],
};

export interface Material {
  source:string; inPlaneWpmk:number; throughWpmk:number; densityKgpm3:number; specificHeatJpkgk:number; rangeC:Point;
}
interface HeatDevice {
  reference:string; layer:string; pins:string[]; source:string; powerW:number; coefficientPerK:number|null;
  package:{caseBoardKpw:number;caseJpk:number;junctionCaseKpw:number|null;junctionJpk:number|null;fixedCaseC:number|null;caseAmbientKpw:number|null}|null;
}
export interface ThermalSettings {
  edgeM:number;levels:number;maxNodes:number;ambientC:number;topHWpm2k:number;bottomHWpm2k:number;sideHWpm2k:number;
  thresholdC:number;copper:Material;dielectric:Material;mask:Material;maskThicknessM:number;
  devices:HeatDevice[];contacts:unknown[];
  continuation?:{stopS:number|null}|null;
  transient:null|{
    initialC:number;feedback:boolean;copperCoefficientPerK:number|null;referenceLoadA:number;referenceTemperatureC:number;
    windows:{startS:number;endS:number;loadA:number;ambientC:number|null}[];frameTimesS:number[];maxStepS:number;minStepS:number;
    toleranceK:number;relaxation:number;maxIterations:number;stepBudget:number;
  };
}
export interface ThermalCell {
  layer:number;centerM:Point;areaM2:number;copperAreaM2:number;temperatureC:number;riseK:number;
  gradientKpm:Point;fluxWpm2:Point;throughW:number;sourceW:number;
}
export interface ThermalDevice {
  reference:string;centerM:Point;layer:number;boardC:number;caseC:number|null;junctionC:number|null;lossW:number;
}
export interface HeatHistory {
  timeS:number;loadA:number;maxC:number;minC:number;sourceW:number;energyJ:number;storedJ:number;
  outJ:number;residualJ:number;iterations:number;rejected:number;deviceC:Record<string,number>;deviceW:Record<string,number>;
  events?:Record<string,number[]>;
  electrical?:{phaseCurrentA:Point|null;phaseRmsA:Point|null;phaseResistanceOhm:Point|null;resistanceOhm:Record<string,number>;voltageDropV:Record<string,number>;cycles:number}|null;
}
export interface ThermalOutput {
  layers:string[];cellCount:number;
  levels:{
    cellSizeM:Point;nodes:number;links:number;iterations:number;inputW:number;boundaryW:Record<string,number>;
    residualW:number;maxC:number;minC:number;meanC:number;hotAreaM2:number[];devices:ThermalDevice[];maxChangeK:number|null;
  }[];
  mappings:{source:string;inputW:number;projectedW:number}[];
  transient:null|{feedback:boolean;finished:boolean;checkpointTimeS:number;history:HeatHistory[];frames:{timeS:number}[];peakC:number;peakS:number;overshootS:number;rejectedSteps:number};
}
export interface Parameters {
  boardSha256:string;
  dielectricSource:string;relativePermittivity:number;lossTangent:number;referenceNet:string;referenceOhm:number;
  frequenciesHz:number[];skinEffect:boolean;conductors:{name:string;inlet:Port[];outlet:Port[];net:string;role:string}[];
  material:Study['material'];mesh:Study['mesh'];
}
export interface Network {
  portNames:string[];frequencyHz:Point;resistanceOhm:number[][];inductanceH:number[][];capacitanceF:number[][];
  skin:{port:number;poleRadS:number;deltaOhm:number}[];lossTangent:number;
}
export interface Contact {port:Port;net:string;schematicPath:string|null;centerM:Point;areaM2:number}
export interface PortMap {name:string;role:string;inlet:Contact[];outlet:Contact[];areaM2:number;copperIds:string[];viaIds:string[]}
export interface ParasiticOutput {
  modelDigest:string;referenceOhm:number;ports:PortMap[];model:Network;reducedModel:Network;
  quality:{fullOrder:number;reducedOrder:number;maxMagnitudeError:number;maxPhaseErrorDeg:number;worstFrequencyHz:number;
    heldOutHz:number[];relativeAsymmetry:number;positiveReal:boolean;reduced:boolean};
  levels:{edgeM:number;projectionCellM:number;triangles:number[];unknowns:number[];maxResidual:number;maxPowerError:number;
    change:null|{maxMagnitudeChange:number;maxPhaseChangeDeg:number;peakFrequencyHz:number};loopInductanceH:number}[];
  sweep:{frequencyHz:number;zOhm:Point[][];s:Point[][]}[];
}
export interface PdnSettings {
  rail:string;referencePlane:string;loopState:string;biasV:number|null;temperatureC:number;
  temperatureRangeC:Point;modelFrequencyHz:Point;ports:{name:string;nodes:Point;pads:string[]}[];
  branches:{name:string;nodes:Point;resistanceOhm:number;inductanceH:number;capacitanceF:number;mountingH:number;
    includesMounting:boolean;biasCurve:Point[];tolerance:number;optionalCost:number|null;source:string}[];
  targets:{frequencyHz:Point;allowedV:number;deltaA:number}[];pointsPerDecade:number;maxCost:number|null;
  step:null|{linearRamp:boolean;deltaA:number;riseS:number;tickS:number;samples:number;maxLinearA:number;recoveryBandV:number};
}
export interface Temperature {
  runId:string;timeS:number|null;meanC:number;coefficientPerK:number;inputDigest:string;checksum:string;
}
export interface PdnOutput {
  temperature?:Temperature;thermalQuality?:ParasiticOutput['quality'];
  network:PdnSettings;
  response:{
    branchNames:string[];ports:PdnSettings['ports'];
    points:{frequencyHz:number;targetOhm:number;zOhm:Point[][];currentsA:Point[];magnitudeOhm:number;phaseDeg:number;marginDb:number;condition:number}[];
    extrema:{frequencyHz:number;magnitudeOhm:number;min:boolean;branchCurrentA:Record<string,number>;halfPowerWidthHz:number|null}[];
    violationsHz:Point[];unboundedHz:number[];
    candidates:{mask:number;installed:string[];cost:number;worstMarginDb:number;worstHz:number;worstCorner:number|null;feasible:boolean;reasons:string[]}[];
    optimalMasks:number[];
    step:null|{timeS:number[];loadA:number[];dropV:number[];convolutionV:number[];peakV:number;peakError:number;recoveryS:number|null;
      recoveryError:number|null;settled:boolean;maxErrorV:number;convolutionRecoveryS:number|null;finalV:number};
  };
}
export type Experiment={kind:'thermal';settings:ThermalSettings}
  |{kind:'parasitics';settings:{parameters:Parameters;frozenModel?:string;c103OffsetM:Point|null}}
  |{kind:'output';settings:{parameters:Parameters;frozenModel?:string;includeC106:boolean;temperature?:Temperature|null}}
  |{kind:'pdn';settings:PdnSettings}
  |{kind:'dpt';settings:{extraction:{parameters:Parameters;frozenModel?:string;c103OffsetM:Point|null};pulse:Pulse}}
  |{kind:'emi';settings:EmiSettings}
  |{kind:'replay';settings:ReplaySettings}
  |{kind:'buck';settings:BuckSettings}
  |{kind:'load';settings:{schemaVersion:1;csvDigest:string}};

export interface ExperimentPreview {
  title:string;kind:string;boardSha256:string;studyDigest:string;
  estimate:{sourceRunId?:string;startS?:number;endS?:number;events?:number;rows?:number;heldOut?:number[];cycles?:number;tickS?:number;columns?:number;layers?:number;maxNodes?:number;estimatedBytes?:number;
    ports?:unknown[];maxFrequencyHz?:number;gridCells?:number;estimatedFftBytes?:number;maxTrianglesPerPath?:number;
    diagnostics?:Diagnostic[];samples?:number;rbwHz?:number;stepHz?:number;bandHz?:Point;branches?:number;stepSamples?:number|null};
}
export interface ExperimentRecord {
  runId:string;boardSha256:string;studyDigest:string;inputDigest:string;kind:string;title:string;
  parent:null|{runId:string;inputDigest:string;manifestHash:string};converged:boolean;measurements:string;
  metrics:{key:string;title:string;unit:string;value:number}[];diagnostics:Diagnostic[];elapsedMs:number;peakWorkingSetBytes:number|null;
}
export interface ExperimentRun {
  runId:string;dir:string;record:ExperimentRecord;experiment:Experiment;
  output:ThermalOutput|ParasiticOutput|PdnOutput|EmiOutput|DptOutput|ReplayOutput|BuckOutput|LoadOutput;
}
export type ExperimentSnapshot=ExperimentRun&{board:Board;study:Study};
export type PartKey='cells'|'temperatures'|'history'|'sweep'|'points'|'waveform'|'source'|'spectrum'|'buckSamples';
export interface Part {offset:number;total:number;items:unknown[]}
export type ExperimentInput={study:Study;temperatureRunId?:string;sourceRunId?:string}&({preset:string}|{experiment:Experiment});
export interface ExperimentRequests {
  experimentWindow:[{study:Study;mapping?:WindowMap},{experiment:Experiment;preview:ExperimentPreview}];
  experimentPlan:[ExperimentInput,{experiment:Experiment;preview:ExperimentPreview}];
  experimentRun:[ExperimentInput&{copperRunId?:string;resumeRunId?:string;stopS?:number},ExperimentRun];
  experimentCompare:[{a:string;b:string},LabComparison];
  experimentExport:[{a:string;b:string},LabComparison];
  experimentHistory:[undefined,DocumentData&ExperimentRun];
  experimentPart:[{runId:string;key:PartKey;frame?:number;offset:number;limit:number;stride?:number},Part];
}
export function groupOf(e:Experiment):Group {
  return e.kind==='output'?'pdn':e.kind;
}

export type Channel='plus'|'minus'|'common'|'differential';
export interface EmiSettings {
  source:string;sampleHz:number;
  excitation:{type:'buck';inputV:number;frequencyHz:number;duty:number;edgeS:number;phaseA:Point;ripplePpA:number;caseF:Point;samples:number}
    |{type:'currents'|'measured';synchronous:boolean;antiAliasHz:number};
  fixture:{name:string;pads:string[];ground:string;calibrationPlane:string;supplyOhm:number;feedH:number;
    couplingF:number;terminationOhm:number;cableLengthM:number;cableOhmPm:number;cableHPm:number;cableMutualHPm:number;
    cableToGroundFPm:number;returnOhm:number|null;returnH:number|null;inputF:number;inputEsrOhm:number;inputEslH:number;maxHz:number};
  receiver:{bandHz:Point;rbwHz:number;stepHz:number;dwellS:number;detector:'average'|'peak';
    previewWindow:'rectangular'|'hann';correctionDb:Point;delayS:Point;preCorrected:boolean;noiseFloorDbuv:number};
  filter:null|{seriesOhm:number;seriesH:number;mutualH:number;acrossF:number;acrossEsrOhm:number;toGroundF:number;
    maxDropV:number;loadA:number;minConverterInputOhm:number|null};
}
export interface Spectrum {
  frequencyHz:number;plusV:Point|null;minusV:Point|null;commonV:Point|null;differentialV:Point;
}
export interface Reading {frequencyHz:number;channel:Channel;rmsV:number;dbuv:number|null;belowFloor:boolean}
export interface EmiOutput {
  commonMode:boolean;frequencyStepHz:number;readings:Reading[];maxima:Reading[];
  dcDropV:number|null;maxInputOhm:number|null;sourceCount?:number;spectrumCount?:number;
}
export interface Pulse {
  temperatureC:number;busV:number;gateV:number;gateReference:string;loadH:number;loadOhm:number;shuntOhm:number;
  highSide:{name:string;source:string;gateOhm:number};lowSide:{name:string;source:string;gateOhm:number};
  delayS:number;firstS:number;gapS:number;secondS:number;tailS:number;riseS:number;fallS:number;
  stepS:number;beforeS:number;afterS:number;manualLoopH:number;manualLoopOhm:number;manualPadF:number;
}
export interface DptSample {
  timeS:number;vdsV:number;vgsV:number;idsA:number;vswV:number;loadA:number;gateV:number;highGateV:number;highVgsV:number;channelA:number;sourceV:number;
}
export interface DptMetrics {vdsPeakV:number;vgsDisturbanceV:number;ringingHz:number|null;eonJ:number;eoffJ:number}
export interface DptOutput {
  modelDigest:string;turnOnWindowS:Point;turnOffWindowS:Point;requiredBandwidthHz:number;hardwareStatus:string;
  cases:{variant:string;metrics:DptMetrics;levelMetrics:DptMetrics[];stepS:number;maxRelativeChange:number;converged:boolean;sampleCount:number}[];
  mergePlan:{referenceNode:string;branches:{id:string;kind:string;nodes:string[];valueSi:number|null;source:string;ownership:string;action:string}[]};
  comparisons:{quantity:string;measured:number|null;predicted:number|null;absoluteError:number|null;limit:number|null;uncertainty:number|null;status:string}[];
}

export interface BuckSettings {
  schemaVersion:1;closedLoop:boolean;cycles:number;groundOffsetV:number;maxOrder:number;
}
export interface BuckOutput {
  sampleCount:number;periodTicks:number;tickS:number;
  line:null|{digest:string;order:number;r:number;l:number;returnR:number;returnL:number;maxError:number};
  components:{id:string;kind:string;positive:string;negative:string;value:number;initial:number|null}[];
  cycles:{cycle:number;outputV:number;meanA:Point;rippleA:Point;rising:number[][]}[];
  edges:{phase:number;tick:number;high:boolean;low:boolean}[];
}
export interface BuckSample {
  timeS:number;tick:number;outputV:number;groundV:number;switchV:Point;currentA:Point;
  high:[boolean,boolean];low:[boolean,boolean];active:Point;adc:[number|null,number|null];
}
interface ParametersFit {duty:number;droopOhm:number;lossW:number[]}
export interface LoadOutput {
  breakpointA:number;gain:number;heldOut:number[];light:ParametersFit;main:ParametersFit;
  rows:{row:number;heldOut:boolean;vinV:number;currentA:number;measuredV:number;predictedV:number;
    measuredInputA:number;predictedInputA:number;measuredEfficiencyPct:number|null;predictedEfficiencyPct:number|null;
    voltageErrorPct:number;efficiencyErrorPp:number|null;inputW:number;measuredInputW:number;lossW:number}[];
}

export interface LabComparison {
  comparable:boolean;reasons:string[];
  rows:{key:string;title:string;unit:string;a:number;b:number;delta:number;uncertainty:number|null;verdict:string}[];
  bands:{channel:string;fromHz:number;toHz:number;peakA:number|null;peakB:number|null;hzA:number|null;hzB:number|null;newPeaks:number[];atOldPeakDb:number|null}[];
}

export const replayLabel='开环重放（不向 L1 反馈）';
export interface WindowMap {
  startCommit:number;endCommit:number;highDrive:string;lowDrive:string;busNode:string;
  switchNode:string;outputNode:string;referenceNode:string;loadInductor:string;
}
export const defaultMap:WindowMap={
  startCommit:1,endCommit:11,highDrive:'hi',lowDrive:'lo',busNode:'in',switchNode:'sw',
  outputNode:'out',referenceNode:'0',loadInductor:'L1',
};
interface ReplayWindow {
  startS:number;endS:number;initial:{busV:number;outputV:number;loadA:number;switchV:number};
  events:{timeS:number;highOn:boolean;lowOn:boolean}[];
}
interface ReplaySettings {
  pulse:Pulse;frozenModel:string;
  committed:{mapping:WindowMap;runId:string;recordDigest:string;windowDigest:string;loadH:number;window:ReplayWindow};
}
export interface ReplayOutput {
  sourceRunId:string;recordDigest:string;windowDigest:string;modelDigest:string;label:string;
  window:ReplayWindow;cases:[{variant:'replay';sampleCount:number}];
}
