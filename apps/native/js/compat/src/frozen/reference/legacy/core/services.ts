// @ts-nocheck: v1 reference source, maintained here
import type {
  InspectorService,
  ServicesRegistry,
  ShaderHooks,
  TimelineService,
} from '../../kernel/services';
import type { PMRegistry } from '../registry';

export function timelineService(PM: PMRegistry): TimelineService | null {
  return (PM.Kernel?.services as ServicesRegistry | undefined)?.get<TimelineService>('timeline') ?? null;
}

export function inspectorService(PM: PMRegistry): InspectorService | null {
  return (PM.Kernel?.services as ServicesRegistry | undefined)?.get<InspectorService>('inspector') ?? null;
}

export function shaderHooks(PM: PMRegistry): ShaderHooks | null {
  return (PM.Kernel?.services as ServicesRegistry | undefined)?.get<ShaderHooks>('shaderHooks') ?? null;
}
