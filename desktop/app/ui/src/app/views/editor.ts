import {
  canContinue,
  canIncludeSubdomains,
  delayValues,
  type DurationField,
  type Editor,
  type EditorStep,
  hasAddedRules,
  intentions,
  page,
  PAGE_SIZE,
  presets,
  reviewSummary,
  standalonePatterns,
  steps,
} from '../../domain/editor.ts';
import { longDuration } from '../../domain/format.ts';
import { websiteRows } from '../../domain/rules.ts';
import type { View } from 'effect/ui';
import { MountMascot } from '../Mascot.ts';
import { Message, type Model } from '../model.ts';
import { isMac, lockdownReady, canChangeBlocks, canRequestUnlock, isBusy } from '../status.ts';
import {
  button,
  type H,
  heading,
  icon,
  type IconName,
  muted,
  toggle,
  warningLine,
} from './common.ts';
import { fixedRules, sheet } from './plans.ts';

// The plan editor sheet (specs/app-worker-cli.md 1.8).

const stepTitles: Record<EditorStep, string> = {
  intention: 'Intention',
  boundaries: 'Boundaries',
  commitment: 'Commitment',
};

const headerTitle = (editor: Editor) =>
  editor.mode === 'add' ? 'Add protection' : editor.mode === 'edit' ? 'Edit plan' : 'Create a plan';

const headerDetail = (editor: Editor) => {
  if (editor.mode === 'add') {
    return `Add rules to ${editor.base?.name ?? 'this plan'}. Existing rules and delays stay fixed.`;
  }
  switch (editor.step) {
    case 'intention':
      return 'Start with a suggestion that fits what you want to change.';
    case 'boundaries':
      return 'Name your plan and choose the websites it will block.';
    case 'commitment':
      return 'Review your plan and choose when you can get access.';
  }
};

const section = (h: H, title: string) =>
  h.section.class('panel editor-section').children(h.h3.class('display display-3').children(title));

const textField = (
  h: H,
  label: string,
  placeholder: string,
  value: string,
  onInput: (value: string) => Message,
  onEnter?: Message,
) =>
  h.input
    .attrs({
      type: 'text',
      placeholder,
      'aria-label': label,
      autocomplete: 'off',
      spellcheck: 'false',
    })
    .class('field')
    .value(value)
    .on('input', ({ value }) => onInput(value))
    .on('keydown', (key) =>
      onEnter !== undefined && key.key === 'Enter' && !key.composing ? onEnter : undefined,
    );

/** A list shown 30 items at a time with "a–b of N" and Previous / Next. */
const paged = <A, Row extends View.Content<Message, never>>(
  h: H,
  editor: Editor,
  list: string,
  items: ReadonlyArray<A>,
  row: (item: A) => Row,
) => {
  const current = page(editor, list, items);
  return [
    h.ul.class('rule-list').children(current.items.map(row)),
    current.paged &&
      h.div.class('pager').children(
        h.span
          .class('muted small')
          .children(
            `${current.first + 1}–${Math.min(current.first + PAGE_SIZE, current.total)} of ${current.total}`,
          ),
        button(h, 'Previous', Message.EditorPaged({ list, first: current.first - PAGE_SIZE }), {
          compact: true,
          disabled: current.first === 0,
        }),
        button(h, 'Next', Message.EditorPaged({ list, first: current.first + PAGE_SIZE }), {
          compact: true,
          disabled: current.first + PAGE_SIZE >= current.total,
        }),
      ),
  ];
};

const removable = (
  h: H,
  title: string,
  symbol: IconName,
  onRemove: Message,
  extra: View.Content<Message, never> | false = false,
) =>
  h.li
    .key(title)
    .class('rule-row')
    .children(
      icon(h, symbol, 'faint'),
      h.span.class('grow selectable').children(title),
      extra,
      h.button
        .attr('type', 'button')
        .class('icon-button')
        .attrs({ 'aria-label': `Remove ${title}`, title: `Remove ${title}` })
        .on('click', onRemove)
        .children(icon(h, 'remove')),
    );

const subdomainSwitch = (h: H, editor: Editor, domain: string) =>
  canIncludeSubdomains(domain) &&
  h.button
    .attr('type', 'button')
    .class('switch-row compact')
    .attrs({
      role: 'switch',
      'aria-checked': editor.urlPatterns.includes(`*.${domain}`) ? 'true' : 'false',
      'aria-label': `Include subdomains for ${domain}`,
      title: `Also block subdomains of ${domain}`,
    })
    .on('click', Message.EditorToggledSubdomains({ domain }))
    .children(
      h.span.class('small').children('Include subdomains'),
      h.span.class('switch').attr('aria-hidden', 'true'),
    );

const intentionStep = (h: H, editor: Editor) =>
  h.div.class('stack').children(
    h.div.children(
      heading(h, 2, 'What would you like help with?'),
      muted(
        h,
        'Each choice is only a starting point. You can adjust the settings before starting.',
      ),
    ),
    h.div
      .class('card-grid')
      .attr('role', 'radiogroup')
      .attr('aria-label', 'Starting point')
      .children(
        intentions.map((option) => {
          const selected = editor.intention === option.id;
          return h.button
            .key(option.id)
            .attr('type', 'button')
            .class('choice-card', selected && 'selected')
            .attrs({ role: 'radio', 'aria-checked': selected ? 'true' : 'false' })
            .on('click', Message.EditorSelectedIntention({ intention: option.id }))
            .children(
              h.span.class('choice-check').children(icon(h, selected ? 'check' : 'circle')),
              h.span.class('display choice-title').children(option.title),
              h.span.class('muted small').children(option.detail),
            );
        }),
      ),
  );

const websiteField = (h: H, editor: Editor, label: string) =>
  h.div.class('field-row').children(
    textField(
      h,
      label,
      'example.com or example.com/page',
      editor.websiteInput,
      (value) => Message.EditorChangedWebsite({ value }),
      Message.EditorAddedWebsite(),
    ),
    button(h, 'Add', Message.EditorAddedWebsite(), { disabled: editor.websiteInput.trim() === '' }),
  );

const adultInfo = (h: H) =>
  h.details
    .class('disclosure small muted')
    .children(
      h.summary('How adult website blocking works'),
      h.p.children(
        icon(h, 'list'),
        h.span(
          'Downloads The Block List Project’s adult website list daily. Checks domains and their subdomains on this computer.',
        ),
      ),
      h.p.children(
        icon(h, 'info'),
        h.span('No browsing history is uploaded. No filter catches every adult site.'),
      ),
    );

const boundariesStep = (h: H, editor: Editor) =>
  h.div.class('stack').children(
    section(h, 'Plan name').children(
      textField(h, 'Plan name', 'e.g. Focus time', editor.name, (value) =>
        Message.EditorChangedName({ value }),
      ),
    ),
    section(h, 'Websites').children(
      websiteField(h, editor, 'Website'),
      h.p
        .class('muted small')
        .children('Add a whole site, a page, or a pattern such as *.example.com.'),
      h.div.class('quick-add').children(
        h.span.class('muted').children('Quick add'),
        presets.map((preset) =>
          button(h, preset.name, Message.EditorAddedPreset({ name: preset.name }), {
            compact: true,
            label: `Quick add ${preset.name}`,
          }).key(preset.name),
        ),
      ),
      h.hr,
      editor.domains.length === 0 &&
        editor.urlPatterns.length === 0 &&
        muted(h, 'No websites added yet. Enter an address above or use Quick add.'),
      ...paged(h, editor, 'domains', editor.domains, (domain) =>
        removable(
          h,
          domain,
          'globe',
          Message.EditorRemovedDomain({ domain }),
          subdomainSwitch(h, editor, domain),
        ),
      ),
      ...paged(
        h,
        editor,
        'patterns',
        standalonePatterns(editor.domains, editor.urlPatterns),
        (pattern) => removable(h, pattern, 'link', Message.EditorRemovedPattern({ pattern })),
      ),
    ),
    section(h, 'Allowed websites').children(
      h.p
        .class('muted small')
        .children(
          "Allowed websites override this plan's rules. Another active plan can still block them. You cannot add exceptions after this plan starts.",
        ),
      h.div.class('field-row').children(
        textField(
          h,
          'Allowed website',
          'example.com',
          editor.allowedInput,
          (value) => Message.EditorChangedAllowed({ value }),
          Message.EditorAddedAllowed(),
        ),
        button(h, 'Add', Message.EditorAddedAllowed(), {
          disabled: editor.allowedInput.trim() === '',
          label: 'Add allowed website',
        }),
      ),
      ...paged(h, editor, 'allowed', editor.allowedDomains, (domain) =>
        removable(h, domain, 'allowed', Message.EditorRemovedAllowed({ domain })),
      ),
    ),
    section(h, 'Adult websites').children(
      toggle(h, 'Block adult websites', editor.blocksAdultWebsites, Message.EditorToggledAdult()),
      adultInfo(h),
    ),
  );

const durationPicker = (
  h: H,
  label: string,
  field: DurationField,
  selected: number,
  values: ReadonlyArray<number>,
  untilEnded = false,
) => {
  const options = [...new Set([...values, ...(selected === 0 ? [] : [selected])])].sort(
    (a, b) => a - b,
  );
  const id = `picker-${field}`;
  return h.div.class('summary-line').children(
    h.label.attr('for', id).children(label),
    h.select
      .id(id)
      .class('field picker')
      .value(String(selected))
      .on('change', ({ value }) => Message.EditorChangedDuration({ field, seconds: Number(value) }))
      .children(
        untilEnded && h.option.attr('value', '0').children('Until I end it'),
        options.map((seconds) =>
          h.option
            .key(String(seconds))
            .attr('value', String(seconds))
            .children(longDuration(seconds)),
        ),
      ),
  );
};

const modeCard = (h: H, editor: Editor, mode: 'softLock' | 'lockdown') => {
  const selected = editor.protectionMode === mode;
  const [title, detail] =
    mode === 'softLock' ? ['Pause', 'Breaks allowed'] : ['Hard Pause', 'No breaks'];
  return h.button
    .key(mode)
    .attr('type', 'button')
    .class('mode-card', selected && 'selected')
    .attrs({ role: 'radio', 'aria-checked': selected ? 'true' : 'false' })
    .on('click', Message.EditorSelectedMode({ mode }))
    .children(
      h.span
        .class('grow')
        .children(
          h.span.class('strong block').children(title),
          h.span.class('muted small').children(detail),
        ),
      icon(h, selected ? 'check' : 'circle'),
    );
};

/** Stronger website rules: Screen Time on Mac, browser policies on Windows. */
const protectionPanel = (h: H, model: Model, editor: Editor) => {
  const ready = lockdownReady(model);
  const mac = isMac(model);
  const name = mac ? 'Screen Time protection' : 'Browser protection policies';
  const phase = mac ? model.screenTime?.phase : model.browserProtection?.phase;
  const ending =
    phase === 'waitingForFullUnlock' ||
    phase === 'readyForRelease' ||
    phase === 'releaseInProgress';
  return h.div.class('policy-panel').children(
    h.div.class('summary-line').children(
      h.span.class('strong').children(icon(h, 'shield'), h.span(name)),
      ready
        ? h.span.class('accent').children(icon(h, 'check'), h.span('Ready'))
        : (phase === 'inactive' || phase === 'pendingSetup') &&
            button(
              h,
              mac ? 'Set up' : 'Turn on',
              mac ? Message.ClickedScreenTimeSetup() : Message.ClickedBrowserProtectionSetup(),
              {
                primary: editor.protectionMode === 'lockdown',
                compact: true,
                label: mac ? 'Set up Screen Time' : 'Turn on browser protection policies',
              },
            ),
    ),
    muted(
      h,
      mac
        ? 'Apple’s website restrictions, with a private code kept by Hard Pause.'
        : 'Browsers follow your plans’ website rules and keep private windows off.',
    ),
    !ready &&
      h.p
        .class('small strong')
        .children(
          ending
            ? `Wait for ${mac ? name : 'browser protection policies'} to finish ending before starting this plan.`
            : editor.protectionMode === 'softLock'
              ? 'Optional for this plan.'
              : 'Required for Hard Pause.',
        ),
  );
};

const reviewRules = (h: H, editor: Editor) => {
  const rows = websiteRows(editor.domains, editor.urlPatterns);
  return h.div.class('stack small-gap').children(
    rows.length === 0
      ? muted(h, editor.blocksAdultWebsites ? 'No individual websites' : 'No websites')
      : h.h4('Websites'),
    ...paged(h, editor, 'review', rows, (row) =>
      h.li
        .key(row.title)
        .class('summary-line')
        .children(
          h.span.class('selectable').children(row.title),
          row.includesSubdomains && h.span.class('muted small').children('Includes subdomains'),
        ),
    ),
    editor.allowedDomains.length > 0 && h.h4('Allowed websites'),
    ...(editor.allowedDomains.length > 0
      ? paged(h, editor, 'reviewAllowed', editor.allowedDomains, (domain) =>
          h.li.key(domain).class('selectable').children(domain),
        )
      : []),
    h.h4('Adult websites'),
    muted(h, editor.blocksAdultWebsites ? 'Block adult websites' : 'Do not block adult websites'),
  );
};

const commitmentStep = (h: H, model: Model, editor: Editor) => {
  const breaks = editor.protectionMode === 'softLock';
  return section(h, editor.name.trim()).children(
    h.details
      .class('disclosure')
      .children(
        h.summary.children(icon(h, 'list'), h.span(reviewSummary(editor))),
        reviewRules(h, editor),
      ),
    h.hr,
    h.div.class('stack small-gap').children(
      h.p.class('strong').attr('id', 'plan-type').children('Plan type'),
      h.div
        .class('mode-row')
        .attrs({ role: 'radiogroup', 'aria-labelledby': 'plan-type' })
        .children(modeCard(h, editor, 'softLock'), modeCard(h, editor, 'lockdown')),
    ),
    protectionPanel(h, model, editor),
    h.hr,
    breaks &&
      durationPicker(
        h,
        'Duration',
        'fixedDuration',
        editor.hasFixedDuration ? editor.fixedDuration : 0,
        delayValues.fixed,
        true,
      ),
    breaks &&
      durationPicker(h, 'Wait for a break', 'breakDelay', editor.breakDelay, delayValues.access),
    breaks &&
      durationPicker(h, 'Break length', 'breakDuration', editor.breakDuration, delayValues.breaks),
    durationPicker(
      h,
      'Wait to end the plan',
      'fullUnlockDelay',
      editor.fullUnlockDelay,
      delayValues.access,
    ),
    h.p
      .class('muted small')
      .children(
        breaks && editor.hasFixedDuration
          ? `Ends automatically after ${longDuration(editor.fixedDuration)} of recorded active time.`
          : 'Stays active until you request to end it and the waiting period finishes.',
      ),
  );
};

const addStep = (h: H, editor: Editor) => {
  const base = editor.base!;
  return h.div
    .class('stack')
    .children(
      h.p
        .class('accent')
        .children(
          icon(h, 'lock'),
          h.span(
            'You can add websites. You cannot remove existing rules or change the waiting periods while this plan is active.',
          ),
        ),
      h.section.class('panel').children(fixedRules(h, base)),
      section(h, 'Add websites').children(
        websiteField(h, editor, 'Website to add'),
        ...paged(h, editor, 'added', editor.addedDomains, (domain) =>
          removable(h, domain, 'globe', Message.EditorRemovedDomain({ domain })),
        ),
        ...paged(
          h,
          editor,
          'addedPatterns',
          standalonePatterns(editor.addedDomains, editor.addedURLPatterns),
          (pattern) => removable(h, pattern, 'link', Message.EditorRemovedPattern({ pattern })),
        ),
      ),
      !base.rules.blocksAdultWebsites &&
        section(h, 'Adult websites').children(
          toggle(
            h,
            'Block adult websites',
            editor.enableAdultWebsites,
            Message.EditorToggledAdult(),
          ),
        ),
    );
};

const stepIndicator = (h: H, editor: Editor) => {
  const all = steps(editor);
  const current = all.indexOf(editor.step);
  return h.ol
    .class('wizard-steps')
    .attr('aria-label', 'Plan steps')
    .children(
      all.map((step, index) => {
        const complete = index < current;
        return h.li
          .key(step)
          .class(index === current && 'current', complete && 'complete')
          .attrs({
            'aria-current': index === current ? 'step' : undefined,
            'aria-label': `Step ${index + 1}: ${stepTitles[step]}, ${
              index === current ? 'current step' : complete ? 'completed' : 'not completed'
            }`,
          })
          .children(
            h.span
              .class('step-badge')
              .attr('aria-hidden', 'true')
              .children(complete ? icon(h, 'check') : String(index + 1)),
            h.span.attr('aria-hidden', 'true').children(stepTitles[step]),
          );
      }),
    );
};

const footer = (h: H, model: Model, editor: Editor) => {
  const disabled = editor.submitting || isBusy(model);
  const canWrite = canChangeBlocks(model) && !editor.submitting;
  const first = steps(editor)[0];
  const actions =
    editor.mode === 'add'
      ? [
          button(h, 'Save added rules', Message.EditorSavedAdded(), {
            primary: true,
            disabled: disabled || !canRequestUnlock(model) || !hasAddedRules(editor),
          }),
        ]
      : [
          editor.step !== first && button(h, 'Back', Message.EditorWentBack(), { disabled }),
          ...(editor.step !== 'commitment'
            ? [
                button(h, 'Continue', Message.EditorContinued(), {
                  primary: true,
                  disabled: disabled || !canContinue(editor),
                }),
              ]
            : editor.mode === 'create'
              ? [
                  button(h, 'Save for later', Message.EditorSaved({ startNow: false }), {
                    disabled: disabled || !canWrite,
                  }),
                  h.button
                    .attr('type', 'button')
                    .class('button primary')
                    .attrs({
                      'aria-keyshortcuts': 'Control+Enter',
                      title: 'Start plan (Ctrl+Enter)',
                    })
                    .disabled(disabled || !canWrite)
                    .on('click', Message.EditorSaved({ startNow: true }))
                    .children('Start plan'),
                ]
              : [
                  button(h, 'Save changes', Message.EditorSaved({ startNow: false }), {
                    primary: true,
                    disabled: disabled || !canWrite,
                  }),
                ]),
        ];
  return h.footer.class('sheet-footer').children(
    editor.step === 'commitment' &&
      editor.mode !== 'add' &&
      muted(h, 'Starting fixes these rules and waiting periods. You can add rules later.'),
    editor.validation !== undefined
      ? warningLine(h, editor.validation)
      : editor.step === 'boundaries' &&
          editor.mode !== 'add' &&
          !canContinue(editor) &&
          h.p
            .class('muted small')
            .children('Name the plan and add a website or turn on the adult website filter.'),
    h.div.class('actions').children(
      button(h, 'Cancel', Message.EditorCancelled(), { disabled: editor.submitting }),
      editor.submitting &&
        h.span
          .class('progress')
          .attr('role', 'status')
          .children(
            h.span.class('spinner').attr('aria-hidden', 'true'),
            h.span(editor.mode === 'create' ? 'Saving plan…' : 'Saving changes…'),
          ),
      h.span.class('spacer'),
      ...actions,
    ),
  );
};

export const editorSheet = (h: H, model: Model, editor: Editor) =>
  sheet(h, 'editor-title', 'editor', Message.EditorCancelled())
    .on('keydown', (key) =>
      key.key === 'Enter' && key.ctrl && editor.mode === 'create' && editor.step === 'commitment'
        ? Message.EditorSaved({ startNow: true })
        : undefined,
    )
    .children(
      h.header.class('sheet-header').children(
        h.div
          .class('grow')
          .children(
            h.h2.id('editor-title').class('display display-1').children(headerTitle(editor)),
            muted(h, headerDetail(editor)),
          ),
        h.button
          .attr('type', 'button')
          .class('mascot mascot-120')
          .attrs({ 'aria-label': 'Say hello to Low Light', title: 'Say hello to Low Light' })
          .onMount(
            MountMascot({
              mood: 'resting',
              active: model.dialog === undefined,
              greetings: editor.greetings,
            }),
          ),
      ),
      editor.mode !== 'add' && stepIndicator(h, editor),
      h.div
        .class('sheet-body')
        .attr('inert', editor.submitting ? '' : undefined)
        .children(
          editor.mode === 'add'
            ? addStep(h, editor)
            : editor.step === 'intention'
              ? intentionStep(h, editor)
              : editor.step === 'boundaries'
                ? boundariesStep(h, editor)
                : commitmentStep(h, model, editor),
        ),
      footer(h, model, editor),
    );
