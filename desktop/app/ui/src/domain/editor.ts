import { Schema } from 'effect';
import { type Block, Draft, ProtectionMode } from './model.ts';
import {
  addRules,
  allowedDomain,
  classifyWebsite,
  graphemeCount,
  normalizeRules,
  parsePattern,
  sameRules,
  websiteRows,
} from './rules.ts';

// The plan editor: create, edit, and add protection to an active plan. Pure
// state transitions; `app/App.ts` sends the drafts they produce.

export const Intention = Schema.Literals(['focus', 'lessTime', 'stayAway', 'custom']);
export type Intention = typeof Intention.Type;

export const intentions: ReadonlyArray<{
  readonly id: Intention;
  readonly title: string;
  readonly detail: string;
  readonly suggestedName: string;
  readonly breakDelay: number;
  readonly fullUnlockDelay: number;
  readonly breakDuration: number;
  readonly fixedDuration: number | undefined;
}> = [
  {
    id: 'focus',
    title: 'Focus for a while',
    detail: 'One hour, with short waits.',
    suggestedName: 'Focus time',
    breakDelay: 300,
    fullUnlockDelay: 900,
    breakDuration: 300,
    fixedDuration: 3_600,
  },
  {
    id: 'lessTime',
    title: 'Spend less time',
    detail: 'No end date. Wait 15 minutes for a break and 1 day to end the plan.',
    suggestedName: 'Less time',
    breakDelay: 900,
    fullUnlockDelay: 86_400,
    breakDuration: 900,
    fixedDuration: undefined,
  },
  {
    id: 'stayAway',
    title: 'Stay away',
    detail: 'No end date. Wait 1 day for a break and 7 days to end the plan.',
    suggestedName: 'Stay away',
    breakDelay: 86_400,
    fullUnlockDelay: 604_800,
    breakDuration: 900,
    fixedDuration: undefined,
  },
  {
    id: 'custom',
    title: 'Set it up myself',
    detail: 'Start with an empty plan.',
    suggestedName: '',
    breakDelay: 3_600,
    fullUnlockDelay: 86_400,
    breakDuration: 900,
    fixedDuration: undefined,
  },
];

export const presets: ReadonlyArray<{ readonly name: string; readonly domains: Array<string> }> = [
  { name: 'Social', domains: ['facebook.com', 'instagram.com', 'tiktok.com', 'x.com'] },
  { name: 'Video', domains: ['netflix.com', 'twitch.tv', 'youtube.com'] },
  { name: 'News', domains: ['cnn.com', 'news.google.com', 'reddit.com'] },
];

export const delayValues = {
  access: [300, 900, 3_600, 21_600, 86_400, 259_200, 604_800],
  breaks: [300, 900, 1_800, 3_600],
  fixed: [3_600, 21_600, 86_400, 259_200, 604_800],
} as const;

export const EditorStep = Schema.Literals(['intention', 'boundaries', 'commitment']);
export type EditorStep = typeof EditorStep.Type;

export const DurationField = Schema.Literals([
  'fixedDuration',
  'breakDelay',
  'breakDuration',
  'fullUnlockDelay',
]);
export type DurationField = typeof DurationField.Type;

export const Editor = Schema.Struct({
  /** create: new plan; edit: inactive plan; add: active plan, rules can only grow. */
  mode: Schema.Literals(['create', 'edit', 'add']),
  blockId: Schema.optional(Schema.String),
  revision: Schema.optional(Schema.Number),
  /** The saved draft in edit and add modes. */
  base: Schema.optional(Draft),
  step: EditorStep,
  intention: Schema.optional(Intention),
  name: Schema.String,
  websiteInput: Schema.String,
  allowedInput: Schema.String,
  domains: Schema.Array(Schema.String),
  urlPatterns: Schema.Array(Schema.String),
  allowedDomains: Schema.Array(Schema.String),
  blocksAdultWebsites: Schema.Boolean,
  protectionMode: ProtectionMode,
  breakDelay: Schema.Number,
  fullUnlockDelay: Schema.Number,
  breakDuration: Schema.Number,
  hasFixedDuration: Schema.Boolean,
  fixedDuration: Schema.Number,
  addedDomains: Schema.Array(Schema.String),
  addedURLPatterns: Schema.Array(Schema.String),
  enableAdultWebsites: Schema.Boolean,
  validation: Schema.optional(Schema.String),
  submitting: Schema.Boolean,
  /** First item of each paged list, by list name. */
  pages: Schema.Record(Schema.String, Schema.Number),
  /** How many times the mascot should have greeted: once per step or intention change. */
  greetings: Schema.Number,
});
export type Editor = typeof Editor.Type;

export const steps = (editor: Editor): ReadonlyArray<EditorStep> =>
  editor.mode === 'create'
    ? ['intention', 'boundaries', 'commitment']
    : ['boundaries', 'commitment'];

const base = {
  websiteInput: '',
  allowedInput: '',
  addedDomains: [],
  addedURLPatterns: [],
  enableAdultWebsites: false,
  submitting: false,
  pages: {},
  greetings: 0,
} as const;

export const newEditor = (): Editor => ({
  ...base,
  mode: 'create',
  step: 'intention',
  name: '',
  domains: [],
  urlPatterns: [],
  allowedDomains: [],
  blocksAdultWebsites: false,
  protectionMode: 'softLock',
  breakDelay: 3_600,
  fullUnlockDelay: 86_400,
  breakDuration: 900,
  hasFixedDuration: false,
  fixedDuration: 86_400,
});

/** Opens a saved plan. Generated `www.` aliases of `*.domain` patterns are hidden again. */
export const editorFor = (block: Block): Editor => {
  const { draft } = block;
  const adult = draft.rules.blockedAdultDomains;
  const patterns = [...draft.rules.blockedURLPatterns];
  for (const domain of adult) {
    if (!domain.startsWith('www.') && adult.includes(`www.${domain}`)) {
      if (!patterns.includes(`*.${domain}`)) patterns.push(`*.${domain}`);
    }
  }
  const aliases = new Set(
    patterns.flatMap((pattern) => {
      const parsed = parsePattern(pattern);
      return parsed?.subdomains && parsed.scheme === undefined && parsed.resource === undefined
        ? [`www.${parsed.host}`]
        : [];
    }),
  );
  const domains = draft.rules.blockedDomains.filter((domain) => !aliases.has(domain));
  for (const domain of adult) {
    if (domain.startsWith('www.') && adult.includes(domain.slice(4))) continue;
    if (!domains.includes(domain)) domains.push(domain);
  }
  return {
    ...base,
    mode: block.phase.kind === 'inactive' ? 'edit' : 'add',
    blockId: block.id,
    revision: block.revision,
    base: draft,
    step: 'boundaries',
    name: draft.name,
    domains,
    urlPatterns: patterns,
    allowedDomains: [...draft.rules.allowedDomains],
    blocksAdultWebsites: draft.rules.blocksAdultWebsites,
    protectionMode: draft.protectionMode,
    breakDelay: draft.breakDelay,
    fullUnlockDelay: draft.fullUnlockDelay,
    breakDuration: draft.breakDuration,
    hasFixedDuration: draft.elapsedDuration !== undefined,
    fixedDuration: draft.elapsedDuration ?? 86_400,
  };
};

export const selectIntention = (editor: Editor, id: Intention): Editor => {
  if (editor.intention === id) return editor;
  const option = intentions.find((item) => item.id === id)!;
  const previous = intentions.find((item) => item.id === editor.intention)?.suggestedName;
  return {
    ...editor,
    intention: id,
    name: editor.name === '' || editor.name === previous ? option.suggestedName : editor.name,
    breakDelay: option.breakDelay,
    fullUnlockDelay: option.fullUnlockDelay,
    breakDuration: option.breakDuration,
    hasFixedDuration: option.fixedDuration !== undefined,
    fixedDuration: option.fixedDuration ?? 86_400,
    validation: undefined,
    greetings: editor.greetings + 1,
  };
};

export const INVALID_WEBSITE =
  'Enter a website or pattern such as example.com, example.com/page, or *.example.com.';
export const INVALID_ALLOWED = 'Enter a whole website domain, such as example.com.';

const without = (values: ReadonlyArray<string>, value: string) => values.filter((v) => v !== value);
const withValue = (values: ReadonlyArray<string>, value: string) =>
  values.includes(value) ? [...values] : [...values, value];

/** Adds the website field's text. Returns the editor with a validation message when it is invalid. */
export const addWebsite = (editor: Editor): Editor => {
  const input = editor.websiteInput.trim();
  if (input === '') return editor;
  const website = classifyWebsite(input);
  if (website === undefined) return { ...editor, validation: INVALID_WEBSITE };
  const cleared = { ...editor, websiteInput: '', validation: undefined };
  if (editor.mode === 'add') {
    const rules = editor.base!.rules;
    if (website.kind === 'domain') {
      return {
        ...cleared,
        addedDomains: rules.blockedDomains.includes(website.domain)
          ? [...editor.addedDomains]
          : withValue(editor.addedDomains, website.domain),
        addedURLPatterns:
          website.wildcard === undefined || rules.blockedURLPatterns.includes(website.wildcard)
            ? [...editor.addedURLPatterns]
            : withValue(editor.addedURLPatterns, website.wildcard),
      };
    }
    return {
      ...cleared,
      addedURLPatterns: rules.blockedURLPatterns.includes(website.pattern)
        ? [...editor.addedURLPatterns]
        : withValue(editor.addedURLPatterns, website.pattern),
    };
  }
  if (website.kind === 'pattern') {
    return { ...cleared, urlPatterns: withValue(editor.urlPatterns, website.pattern) };
  }
  if (editor.domains.includes(website.domain)) return cleared;
  return {
    ...cleared,
    domains: [...editor.domains, website.domain],
    urlPatterns:
      website.wildcard === undefined
        ? [...editor.urlPatterns]
        : withValue(editor.urlPatterns, website.wildcard),
  };
};

export const addAllowed = (editor: Editor): Editor => {
  const input = editor.allowedInput.trim();
  if (input === '') return editor;
  const domain = allowedDomain(input);
  if (domain === undefined) return { ...editor, validation: INVALID_ALLOWED };
  return {
    ...editor,
    allowedInput: '',
    allowedDomains: withValue(editor.allowedDomains, domain),
    validation: undefined,
  };
};

export const addPreset = (editor: Editor, name: string): Editor => {
  const preset = presets.find((item) => item.name === name);
  if (preset === undefined) return editor;
  let domains = [...editor.domains];
  let urlPatterns = [...editor.urlPatterns];
  for (const domain of preset.domains) {
    domains = withValue(domains, domain);
    urlPatterns = withValue(urlPatterns, `*.${domain}`);
  }
  return { ...editor, domains, urlPatterns, validation: undefined };
};

export const removeDomain = (editor: Editor, domain: string): Editor =>
  editor.mode === 'add'
    ? {
        ...editor,
        addedDomains: without(editor.addedDomains, domain),
        addedURLPatterns: without(editor.addedURLPatterns, `*.${domain}`),
      }
    : {
        ...editor,
        domains: without(editor.domains, domain),
        urlPatterns: without(editor.urlPatterns, `*.${domain}`),
      };

export const removePattern = (editor: Editor, pattern: string): Editor =>
  editor.mode === 'add'
    ? { ...editor, addedURLPatterns: without(editor.addedURLPatterns, pattern) }
    : { ...editor, urlPatterns: without(editor.urlPatterns, pattern) };

export const removeAllowed = (editor: Editor, domain: string): Editor => ({
  ...editor,
  allowedDomains: without(editor.allowedDomains, domain),
});

/** Whether a domain row can include subdomains (an IP address cannot). */
export const canIncludeSubdomains = (domain: string): boolean =>
  parsePattern(`*.${domain}`) !== undefined;

export const toggleSubdomains = (editor: Editor, domain: string): Editor => {
  const wildcard = `*.${domain}`;
  return {
    ...editor,
    urlPatterns: editor.urlPatterns.includes(wildcard)
      ? without(editor.urlPatterns, wildcard)
      : [...editor.urlPatterns, wildcard],
  };
};

/** Patterns that are not the `*.domain` of a listed domain. */
export const standalonePatterns = (
  domains: ReadonlyArray<string>,
  patterns: ReadonlyArray<string>,
): Array<string> => {
  const covered = new Set(domains.map((domain) => `*.${domain}`));
  return patterns.filter((pattern) => !covered.has(pattern));
};

export const setDuration = (editor: Editor, field: DurationField, seconds: number): Editor =>
  field === 'fixedDuration'
    ? {
        ...editor,
        hasFixedDuration: seconds !== 0,
        fixedDuration: seconds === 0 ? editor.fixedDuration : seconds,
      }
    : { ...editor, [field]: seconds };

const hasRules = (editor: Editor) =>
  editor.domains.length > 0 || editor.urlPatterns.length > 0 || editor.blocksAdultWebsites;

export const canContinue = (editor: Editor): boolean => {
  switch (editor.step) {
    case 'intention':
      return editor.intention !== undefined;
    case 'boundaries':
      return editor.name.trim() !== '' && (hasRules(editor) || editor.websiteInput.trim() !== '');
    case 'commitment':
      return false;
  }
};

export const hasAddedRules = (editor: Editor): boolean =>
  editor.addedDomains.length > 0 ||
  editor.addedURLPatterns.length > 0 ||
  editor.enableAdultWebsites ||
  editor.websiteInput.trim() !== '';

const savedFields = [
  'name',
  'domains',
  'urlPatterns',
  'allowedDomains',
  'blocksAdultWebsites',
  'protectionMode',
  'breakDelay',
  'fullUnlockDelay',
  'breakDuration',
  'hasFixedDuration',
  'fixedDuration',
] as const;

/** Whether closing the editor loses work. A goal alone is no work. */
export const hasChanges = (editor: Editor): boolean => {
  if (editor.websiteInput.trim() !== '' || editor.allowedInput.trim() !== '') return true;
  switch (editor.mode) {
    case 'add':
      return hasAddedRules(editor);
    case 'create':
      return hasRules(editor) || editor.allowedDomains.length > 0;
    case 'edit': {
      const saved = editorFor({
        id: '',
        revision: 0,
        draft: editor.base!,
        phase: { kind: 'inactive' },
      });
      return savedFields.some(
        (field) => JSON.stringify(editor[field]) !== JSON.stringify(saved[field]),
      );
    }
  }
};

const MIN_DELAY = 60;
const MAX_DELAY = 366 * 86_400;
const policyMessages: Record<string, string> = {
  too_many_rules: 'The plan has too many rules.',
  no_rules: 'Add a website or block adult websites.',
  invalid_domain: 'A website in this plan is not valid, or is there twice.',
  invalid_url_pattern: 'A page or pattern in this plan is not valid, or is there twice.',
  invalid_adult_rules:
    'The adult website rules do not match. Turn Block adult websites off and on again.',
  invalid_mutation_name: 'Enter a plan name with 120 characters or fewer.',
  invalid_break_delay: 'The wait for a break must be from 1 minute to 366 days.',
  invalid_full_unlock_delay: 'The wait to end the plan must be from 1 minute to 366 days.',
  invalid_break_duration: 'The break length must be from 1 minute to 366 days.',
  invalid_fixed_duration: 'The duration must be from 1 minute to 366 days.',
  invalid_mutation_fixed_plan: 'A Hard Pause plan cannot have a duration.',
};

/** Validates a draft for a create or update request, as `policy::validate_draft` does. */
export const validateDraft = (draft: Draft): string | undefined => {
  const fail = (code: string) => policyMessages[code];
  const name = draft.name.trim();
  if (name === '' || graphemeCount(name) > 120) return fail('invalid_mutation_name');
  const { rules } = draft;
  if (
    rules.blockedDomains.length +
      rules.allowedDomains.length +
      rules.blockedAdultDomains.length +
      rules.blockedURLPatterns.length >
    10_000
  ) {
    return fail('too_many_rules');
  }
  if (
    rules.blockedDomains.length === 0 &&
    rules.blockedAdultDomains.length === 0 &&
    rules.blockedURLPatterns.length === 0 &&
    !rules.blocksAdultWebsites
  ) {
    return fail('no_rules');
  }
  for (const [value, code] of [
    [draft.breakDelay, 'invalid_break_delay'],
    [draft.fullUnlockDelay, 'invalid_full_unlock_delay'],
    [draft.breakDuration, 'invalid_break_duration'],
    [draft.elapsedDuration, 'invalid_fixed_duration'],
  ] as const) {
    if (
      value !== undefined &&
      !(Number.isFinite(value) && value >= MIN_DELAY && value <= MAX_DELAY)
    ) {
      return fail(code);
    }
  }
  if (draft.protectionMode === 'lockdown' && draft.elapsedDuration !== undefined) {
    return fail('invalid_mutation_fixed_plan');
  }
  return undefined;
};

/** The draft the editor describes, with normalized rules and a trimmed name. */
export const draftOf = (editor: Editor): Draft => ({
  name: editor.name.trim(),
  rules: normalizeRules({
    blockedDomains: editor.domains,
    allowedDomains: editor.allowedDomains,
    blockedAdultDomains: [],
    blockedURLPatterns: editor.urlPatterns,
    blocksAdultWebsites: editor.blocksAdultWebsites,
  }),
  protectionMode: editor.protectionMode,
  breakDelay: editor.breakDelay,
  fullUnlockDelay: editor.fullUnlockDelay,
  breakDuration: editor.breakDuration,
  ...(editor.protectionMode === 'softLock' && editor.hasFixedDuration
    ? { elapsedDuration: editor.fixedDuration }
    : {}),
});

/** Commits text left in the website fields, then validates. */
export const commitPending = (editor: Editor): Editor => {
  const added = addWebsite(editor);
  return added.validation === undefined ? addAllowed(added) : added;
};

export type Submission =
  | { readonly kind: 'invalid'; readonly editor: Editor }
  | { readonly kind: 'ready'; readonly editor: Editor; readonly draft: Draft };

export const advance = (editor: Editor): Editor => {
  const cleared = { ...editor, validation: undefined };
  switch (editor.step) {
    case 'intention':
      return { ...cleared, step: 'boundaries', greetings: editor.greetings + 1 };
    case 'boundaries': {
      const committed = commitPending(cleared);
      if (committed.validation !== undefined) return committed;
      const problem = validateDraft(draftOf(committed));
      return problem === undefined
        ? { ...committed, step: 'commitment', greetings: editor.greetings + 1 }
        : { ...committed, validation: problem };
    }
    case 'commitment':
      return editor;
  }
};

export const goBack = (editor: Editor): Editor => {
  const cleared = { ...editor, validation: undefined };
  if (editor.step === 'commitment') {
    return { ...cleared, step: 'boundaries', greetings: editor.greetings + 1 };
  }
  if (editor.step === 'boundaries' && editor.mode === 'create') {
    return { ...cleared, step: 'intention', greetings: editor.greetings + 1 };
  }
  return cleared;
};

/** Prepares the draft for "Save for later", "Start plan" or "Save changes". */
export const submit = (editor: Editor): Submission => {
  const committed = commitPending({ ...editor, validation: undefined });
  if (committed.validation !== undefined) return { kind: 'invalid', editor: committed };
  const draft = draftOf(committed);
  const problem = validateDraft(draft);
  return problem === undefined
    ? { kind: 'ready', editor: committed, draft }
    : { kind: 'invalid', editor: { ...committed, validation: problem } };
};

/** Prepares the grown draft of an active plan. Existing rules and delays stay fixed. */
export const submitAdded = (editor: Editor): Submission => {
  const committed = addWebsite({ ...editor, validation: undefined });
  if (committed.validation !== undefined) return { kind: 'invalid', editor: committed };
  const current = editor.base!;
  const rules = addRules(
    current.rules,
    committed.addedDomains,
    committed.addedURLPatterns,
    committed.enableAdultWebsites,
  );
  if (sameRules(rules, current.rules)) {
    return {
      kind: 'invalid',
      editor: {
        ...committed,
        validation: 'These websites are already in the plan. Add a new one.',
      },
    };
  }
  const draft = { ...current, rules };
  const problem = validateDraft(draft);
  return problem === undefined
    ? { kind: 'ready', editor: committed, draft }
    : { kind: 'invalid', editor: { ...committed, validation: problem } };
};

/** "3 websites · Adult websites" or "No websites". */
export const reviewSummary = (editor: Editor): string => {
  const sites = websiteRows(editor.domains, editor.urlPatterns).length;
  const parts = [
    sites > 0 ? `${sites} website${sites === 1 ? '' : 's'}` : undefined,
    editor.blocksAdultWebsites ? 'Adult websites' : undefined,
  ].filter((part) => part !== undefined);
  return parts.length === 0 ? 'No websites' : parts.join(' · ');
};

export const PAGE_SIZE = 30;

export const page = <A>(
  editor: { readonly pages: Readonly<Record<string, number>> },
  list: string,
  items: ReadonlyArray<A>,
) => {
  const start = Math.min(editor.pages[list] ?? 0, Math.max(0, items.length - 1));
  const first = items.length === 0 ? 0 : start - (start % PAGE_SIZE);
  return {
    items: items.slice(first, first + PAGE_SIZE),
    first,
    total: items.length,
    paged: items.length > PAGE_SIZE,
  };
};
