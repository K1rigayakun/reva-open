import registryJson from '../../../features/feature-registry.v1.json';
import type { FeatureDefinition, FeatureRegistry } from './feature-types';

/**
 * The canonical registry, the same file Rust embeds and validates at startup. This is the only
 * feature list in the frontend. The cast is needed because a JSON module widens literals to
 * `string`; tests/registry/registry.test.ts checks the data against the schema enums.
 */
export const featureRegistry = registryJson as FeatureRegistry;

const byId = new Map(featureRegistry.features.map((feature) => [feature.id, feature]));

export const featureById = (id: number): FeatureDefinition | undefined => byId.get(id);

/** UI hint only (hide or disable a control). Rust `dispatch_feature` decides. */
export const isActionAllowed = (id: number, action: string): boolean =>
  byId.get(id)?.actions.includes(action) ?? false;
