/** The registry fields the arc menu needs. Pass `features` of `features/feature-registry.v1.json`. */
export interface ArcFeature {
  id: number;
  homePillId: string;
  categoryId: number;
}

export interface ArcEntry {
  /** `quick-search`, `profile:<name>`, `feature:<id>`, `pill:<homePillId>`, `category:<id>` or `settings`. */
  id: string;
  kind: 'search' | 'profile' | 'feature' | 'pill' | 'category' | 'settings';
}

/** docs/04 §4.13 profile chips. */
const PROFILES = ['coding', 'gaming', 'study', 'music', 'minimal'];
/** Home ids that are not a dedicated pill: they resolve to a category entry or to Settings. */
const NOT_A_PILL = new Set(['generic-category', 'settings-only']);

/**
 * Arc menu entries in the order of docs/04 §4.13: Quick Search, profiles, pinned, recent,
 * dedicated pill homes, categories, Settings. Pinned and recent are feature ids.
 */
export function buildArcEntries(features: readonly ArcFeature[], pinned: readonly number[] = [], recent: readonly number[] = []): ArcEntry[] {
  const pills = [...new Set(features.map((feature) => feature.homePillId))].filter((id) => !NOT_A_PILL.has(id));
  const categories = [...new Set(features.map((feature) => feature.categoryId))].sort((a, b) => a - b);
  const shortcuts = [...new Set([...pinned, ...recent])];
  return [
    { id: 'quick-search', kind: 'search' },
    ...PROFILES.map((name): ArcEntry => ({ id: `profile:${name}`, kind: 'profile' })),
    ...shortcuts.map((id): ArcEntry => ({ id: `feature:${id}`, kind: 'feature' })),
    ...pills.map((id): ArcEntry => ({ id: `pill:${id}`, kind: 'pill' })),
    ...categories.map((id): ArcEntry => ({ id: `category:${id}`, kind: 'category' })),
    { id: 'settings', kind: 'settings' },
  ];
}

/** The entry whose activation opens the feature's home: step two of `open arc -> select`. */
export function arcEntryFor(feature: ArcFeature): string {
  if (feature.homePillId === 'settings-only') return 'settings';
  if (feature.homePillId === 'generic-category') return `category:${feature.categoryId}`;
  return `pill:${feature.homePillId}`;
}
