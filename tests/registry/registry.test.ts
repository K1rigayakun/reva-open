import { describe, expect, it } from 'vitest';
import generatedRsRaw from '../../docs/generated/feature_types.rs?raw';
import generatedTsRaw from '../../docs/generated/feature-types.ts?raw';
import schema from '../../features/feature-registry.v1.schema.json';
import statusSchema from '../../features/feature-status.v1.schema.json';
import { featureById, featureRegistry, isActionAllowed } from '../../src/lib/features/registry';
import type { ImplementationStatus } from '../../src/lib/services/tauri-client';

const generatedTs = generatedTsRaw.replaceAll('\r\n', '\n');
const generatedRs = generatedRsRaw.replaceAll('\r\n', '\n');
const featureSchema = schema.properties.features.items;
const props = featureSchema.properties;
const DEFAULT_ENABLED_IDS = [1, 2, 3, 4, 15, 29, 32, 68, 135, 168, 201, 223, 230, 235, 236];

/** Generated type name, the schema enum it must equal, and the registry field that uses it. */
const ENUMS = [
  ['FeatureSurface', props.surface.enum, 'surface'],
  ['FeatureIconKey', props.iconKey.enum, 'iconKey'],
  ['PermissionKind', props.permissions.items.enum, 'permissions'],
  ['HomePillId', props.homePillId.enum, 'homePillId'],
  ['ResourceClass', props.resourceClass.enum, 'resourceClass'],
  ['SafeModePolicy', props.safeModePolicy.enum, 'safeModePolicy'],
  ['FeatureAvailability', props.availability.enum, 'availability'],
  ['FeatureModule', props.module.enum, 'module'],
] as const;

function block(source: string, opener: string): string {
  const body = new RegExp(`${opener} \\{\\n([\\s\\S]*?)\\n\\}`).exec(source)?.[1];
  if (body === undefined) throw new Error(`${opener} is missing from the generated file`);
  return body;
}

function tsUnion(name: string): string[] {
  const members = new RegExp(`^export type ${name} = (.+);$`, 'm').exec(generatedTs)?.[1];
  if (members === undefined) throw new Error(`union ${name} is missing from the generated file`);
  return members.split(' | ').map((literal) => JSON.parse(literal) as string);
}

const tsFields = (name: string): string[] =>
  [...block(generatedTs, `export interface ${name}`).matchAll(/^ {2}(\w+): /gm)].map((match) => match[1] ?? '');

const rsVariants = (name: string): string[] =>
  [...block(generatedRs, `pub enum ${name}`).matchAll(/#\[serde\(rename = ("[^"]*")\)\]/g)].map(
    (match) => JSON.parse(match[1] ?? '""') as string,
  );

const camel = (snake: string): string => snake.replace(/_(\w)/g, (_, letter: string) => letter.toUpperCase());

const rsFields = (name: string): string[] =>
  [...block(generatedRs, `pub struct ${name}`).matchAll(/^ {4}pub (\w+): /gm)].map((match) => camel(match[1] ?? ''));

describe('RRT-004 generated types equal the schema (REG-003)', () => {
  it.each(ENUMS)('%s lists exactly the schema enum, in TypeScript and in Rust', (name, values) => {
    expect(tsUnion(name)).toEqual(values);
    expect(rsVariants(name)).toEqual(values);
  });

  it('FeatureDefinition has exactly the schema fields in both languages', () => {
    expect(Object.keys(props)).toEqual(featureSchema.required);
    expect(featureSchema.additionalProperties).toBe(false);
    expect(tsFields('FeatureDefinition').sort()).toEqual([...featureSchema.required].sort());
    expect(rsFields('FeatureDefinition').sort()).toEqual([...featureSchema.required].sort());
    expect(generatedRs).toContain('#[serde(rename_all = "camelCase", deny_unknown_fields)]\npub struct FeatureDefinition');
  });

  it('FeatureRegistry has exactly the schema fields in both languages', () => {
    expect(tsFields('FeatureRegistry')).toEqual(schema.required);
    expect(rsFields('FeatureRegistry')).toEqual(schema.required);
  });

  it('the client status type equals the status schema and stays apart from availability', () => {
    // `satisfies` makes tsc reject a missing or extra member of the hand-written union.
    const statuses = { planned: true, partial: true, experimental: true, implemented: true, blocked: true } satisfies Record<
      ImplementationStatus,
      true
    >;
    const statusProps = statusSchema.properties.features.items.properties;
    expect(Object.keys(statuses)).toEqual(statusProps.implementationStatus.enum);
    expect(Object.keys(statusProps)).not.toContain('availability');
    expect(Object.keys(props)).not.toContain('implementationStatus');
  });
});

describe('RRT-005 the frontend reads the one canonical registry (REG-001, REG-005)', () => {
  const { features } = featureRegistry;

  it('holds 240 features with ids 1..240, unique slugs and the locked default set', () => {
    expect(features.map((feature) => feature.id)).toEqual(Array.from({ length: 240 }, (_, index) => index + 1));
    expect(new Set(features.map((feature) => feature.slug)).size).toBe(240);
    expect(features.filter((feature) => feature.defaultEnabled).map((feature) => feature.id)).toEqual(DEFAULT_ENABLED_IDS);
    expect(features.filter((feature) => feature.sourceFlagS)).toHaveLength(22);
  });

  it.each(ENUMS)('every value typed %s is in the schema enum', (_, values, field) => {
    const allowed: readonly string[] = values;
    const used = new Set(features.flatMap((feature) => feature[field]));
    expect([...used].filter((value) => !allowed.includes(value))).toEqual([]);
  });

  it('never lists a retired feature as active', () => {
    expect(featureRegistry.retiredFeatures).toHaveLength(5);
    const names = new Set(features.map((feature) => feature.name));
    expect(featureRegistry.retiredFeatures.filter((name) => names.has(name))).toEqual([]);
  });

  it('looks features up by id and mirrors the action allowlist', () => {
    expect(featureById(1)?.slug).toBe('universal-media-controller');
    expect(featureById(240)?.id).toBe(240);
    expect(featureById(0)).toBeUndefined();
    expect(featureById(241)).toBeUndefined();
    for (const feature of features) {
      expect(feature.actions).toContain('open');
      expect(isActionAllowed(feature.id, 'delete-all')).toBe(false);
      for (const action of feature.actions) expect(isActionAllowed(feature.id, action)).toBe(true);
    }
    expect(isActionAllowed(999, 'open')).toBe(false);
  });
});
