import { describe, expect, it } from 'vitest';
import type { Block } from './model.ts';
import {
  addWebsite,
  draftOf,
  editorFor,
  hasChanges,
  newEditor,
  selectIntention,
  submit,
  submitAdded,
  toggleSubdomains,
  validateDraft,
} from './editor.ts';

const withSites = (...sites: Array<string>) =>
  sites.reduce(
    (editor, site) => addWebsite({ ...editor, websiteInput: site }),
    selectIntention(newEditor(), 'focus'),
  );

describe('plan editor', () => {
  it('rejects text that is not a website', () => {
    const editor = addWebsite({ ...newEditor(), websiteInput: 'not a site' });
    expect(editor.validation).toBe(
      'Enter a website or pattern such as example.com, example.com/page, or *.example.com.',
    );
    expect(editor.websiteInput).toBe('not a site');
  });

  it('adds a site with its subdomains, and can drop them', () => {
    const editor = withSites('YouTube.com');
    expect(editor.domains).toEqual(['youtube.com']);
    expect(editor.urlPatterns).toEqual(['*.youtube.com']);
    expect(toggleSubdomains(editor, 'youtube.com').urlPatterns).toEqual([]);
  });

  it('adds the www alias of a subdomain pattern to the network rules', () => {
    const draft = draftOf({ ...withSites('example.com'), name: 'Focus' });
    expect([...draft.rules.blockedDomains].sort()).toEqual(['example.com', 'www.example.com']);
  });

  it('commits text left in the field when saving', () => {
    const result = submit({ ...selectIntention(newEditor(), 'focus'), websiteInput: 'news.com' });
    expect(result.kind).toBe('ready');
  });

  it('validates the draft like the service', () => {
    const draft = draftOf({ ...withSites('example.com'), name: 'Focus' });
    expect(validateDraft(draft)).toBeUndefined();
    expect(validateDraft({ ...draft, name: ' ' })).toBe(
      'Enter a plan name with 120 characters or fewer.',
    );
    expect(validateDraft({ ...draft, breakDelay: 30 })).toBe(
      'The wait for a break must be from 1 minute to 366 days.',
    );
    expect(validateDraft({ ...draft, protectionMode: 'lockdown', elapsedDuration: 3_600 })).toBe(
      'A Hard Pause plan cannot have a duration.',
    );
    expect(
      validateDraft({
        ...draft,
        rules: { ...draft.rules, blockedDomains: [], blockedURLPatterns: [] },
      }),
    ).toBe('Add a website or block adult websites.');
  });

  it('knows when closing it loses work', () => {
    expect(hasChanges(selectIntention(newEditor(), 'focus'))).toBe(false);
    expect(hasChanges(withSites('example.com'))).toBe(true);
    const draft = draftOf({ ...withSites('example.com'), name: 'Focus' });
    const saved = editorFor({ id: 'a', revision: 1, draft, phase: { kind: 'inactive' } });
    expect(hasChanges(saved)).toBe(false);
    expect(hasChanges({ ...saved, breakDelay: 900 })).toBe(true);
  });

  it('only adds rules to an active plan', () => {
    const draft = draftOf({ ...withSites('example.com'), name: 'Focus' });
    const block: Block = { id: 'a', revision: 3, draft, phase: { kind: 'active' } };
    const editor = editorFor(block);
    expect(editor.mode).toBe('add');
    expect(editor.domains).toEqual(['example.com']);
    const unchanged = submitAdded(editor);
    expect(unchanged.kind).toBe('invalid');
    const added = submitAdded({ ...editor, websiteInput: 'news.com' });
    expect(added.kind === 'ready' && added.draft.breakDelay).toBe(draft.breakDelay);
    expect(added.kind === 'ready' && added.draft.rules.blockedDomains).toContain('news.com');
  });
});
