import {
  canContinue,
  canIncludeSubdomains,
  delayValues,
  type DurationField,
  type Editor,
  type EditorStep,
  hasAddedRules,
  INVALID_ALLOWED,
  INVALID_WEBSITE,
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
import {
  canChangeBlocks,
  canStartNow,
  canRequestUnlock,
  endingText,
  isBusy,
  isMac,
  lockdownReady,
  strongerRulesEnding,
  strongerRulesPhase,
} from '../status.ts';
import {
  button,
  type H,
  heading,
  icon,
  type IconName,
  muted,
  stepList,
  summaryLine,
  toggle,
  warningLine,
  sheet,
} from './common.ts';
import { fixedRules, shortcut } from './plans.ts';

// The plan editor sheet.

const stepTitles: Record<EditorStep, string> = {
  intention: 'Goal',
  boundaries: 'Websites',
  commitment: 'Waits',
};

const headerTitle = (editor: Editor) =>
  editor.mode === 'add'
    ? `Add rules to “${editor.base!.name}”`
    : editor.mode === 'edit'
      ? 'Edit plan'
      : 'New plan';

const section = (h: H, title: string) =>
  h.section.class('editor-section').children(heading(h, 3, title));

interface TextField {
  readonly label: string;
  readonly placeholder: string;
  readonly value: string;
  readonly onInput: (value: string) => Message;
  readonly onEnter?: Message;
  readonly invalid?: boolean;
}

const textField = (h: H, { label, placeholder, value, onInput, onEnter, invalid }: TextField) =>
  h.input
    .attrs({
      type: 'text',
      placeholder,
      'aria-label': label,
      autocomplete: 'off',
      spellcheck: 'false',
      'aria-invalid': invalid ? 'true' : undefined,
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
      h.span.class('small').children('Subdomains'),
      h.span.class('switch').attr('aria-hidden', 'true'),
    );

const intentionStep = (h: H, editor: Editor) =>
  h.section.class('editor-section').children(
    heading(h, 3, 'What do you want to do?'),
    muted(h, 'You can change everything in the next steps.'),
    h.div
      .class('card-grid')
      .attr('role', 'group')
      .attr('aria-label', 'What do you want to do?')
      .children(
        intentions.map((option) => {
          const selected = editor.intention === option.id;
          return h.button
            .key(option.id)
            .attr('type', 'button')
            .class('choice-card', selected && 'selected')
            .attr('aria-pressed', selected ? 'true' : 'false')
            .on('click', Message.EditorSelectedIntention({ intention: option.id }))
            .children(
              h.span
                .class('grow')
                .children(
                  h.span.class('strong').children(option.title),
                  h.span.class('muted small').children(option.detail),
                ),
              icon(h, selected ? 'check' : 'circle'),
            );
        }),
      ),
  );

const websiteField = (h: H, editor: Editor, label: string) =>
  h.div.class('field-row').children(
    textField(h, {
      label,
      placeholder: 'example.com or example.com/page',
      value: editor.websiteInput,
      onInput: (value) => Message.EditorChangedWebsite({ value }),
      onEnter: Message.EditorAddedWebsite(),
      invalid: editor.validation === INVALID_WEBSITE,
    }),
    button(h, 'Add', Message.EditorAddedWebsite(), { disabled: editor.websiteInput.trim() === '' }),
  );

const adultInfo = (h: H) =>
  h.details
    .class('disclosure small muted')
    .children(
      h.summary('How it works'),
      h.p(
        'Hard Pause downloads The Block List Project’s list every day and checks addresses on this computer. No list has every adult website.',
      ),
    );

const boundariesStep = (h: H, editor: Editor) =>
  h.div.class('stack').children(
    section(h, 'Plan name').children(
      textField(h, {
        label: 'Plan name',
        placeholder: 'e.g. Focus time',
        value: editor.name,
        onInput: (value) => Message.EditorChangedName({ value }),
      }),
    ),
    section(h, 'Websites').children(
      websiteField(h, editor, 'Website'),
      h.p
        .class('muted small')
        .children('Add a website, a page, or a pattern such as *.example.com.'),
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
        muted(h, 'No websites yet.'),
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
    section(h, 'Adult websites').children(
      toggle(h, 'Block adult websites', editor.blocksAdultWebsites, Message.EditorToggledAdult()),
      adultInfo(h),
    ),
    section(h, 'Allowed websites').children(
      h.p
        .class('muted small')
        .children(
          'This plan never blocks these. Another active plan still can. You cannot add more after the plan starts.',
        ),
      h.div.class('field-row').children(
        textField(h, {
          label: 'Allowed website',
          placeholder: 'example.com',
          value: editor.allowedInput,
          onInput: (value) => Message.EditorChangedAllowed({ value }),
          onEnter: Message.EditorAddedAllowed(),
          invalid: editor.validation === INVALID_ALLOWED,
        }),
        button(h, 'Add', Message.EditorAddedAllowed(), {
          disabled: editor.allowedInput.trim() === '',
          label: 'Add allowed website',
        }),
      ),
      ...paged(h, editor, 'allowed', editor.allowedDomains, (domain) =>
        removable(h, domain, 'allowed', Message.EditorRemovedAllowed({ domain })),
      ),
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
      .value(String(selected))
      .on('change', ({ value }) => Message.EditorChangedDuration({ field, seconds: Number(value) }))
      .children(
        untilEnded && h.option.attr('value', '0').children('No end date'),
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
    mode === 'softLock' ? ['Pause', 'You can request breaks'] : ['Hard Pause', 'No breaks'];
  return h.button
    .key(mode)
    .attr('type', 'button')
    .class('choice-card', selected && 'selected')
    .attr('aria-pressed', selected ? 'true' : 'false')
    .on('click', Message.EditorSelectedMode({ mode }))
    .children(
      h.span
        .class('grow')
        .children(
          h.span.class('strong').children(title),
          h.span.class('muted small').children(detail),
        ),
      icon(h, selected ? 'check' : 'circle'),
    );
};

/** Stronger website rules: Screen Time on Mac, browser policies on Windows. */
const protectionPanel = (h: H, model: Model, editor: Editor) => {
  const ready = lockdownReady(model);
  const mac = isMac(model);
  const name = mac ? 'Screen Time protection' : 'Browser policies';
  const phase = strongerRulesPhase(model);
  const ending = strongerRulesEnding(model);
  return h.div.class('policy-panel').children(
    h.div.class('summary-line').children(
      h.span.class('strong icon-text').children(icon(h, 'shield'), h.span(name)),
      ready
        ? h.span.class('accent icon-text').children(icon(h, 'check'), h.span('Ready'))
        : (phase === 'inactive' || phase === 'pendingSetup') &&
            button(
              h,
              mac ? 'Set up' : 'Turn on',
              mac ? Message.ClickedScreenTimeSetup() : Message.ClickedBrowserProtectionSetup(),
              {
                primary: editor.protectionMode === 'lockdown',
                compact: true,
                label: mac ? 'Set up Screen Time' : 'Turn on browser policies',
              },
            ),
    ),
    muted(
      h,
      mac
        ? 'Hard Pause sets a Screen Time code and keeps it. Screen Time can also block your plan’s websites.'
        : 'Browsers block your plan’s websites themselves, and private windows are off.',
    ),
    !ready &&
      h.p
        .class(editor.protectionMode === 'lockdown' ? 'accent' : 'muted')
        .children(
          editor.protectionMode === 'softLock'
            ? 'Optional for a Pause plan.'
            : ending
              ? endingText(model)
              : 'A Hard Pause plan needs this.',
        ),
  );
};

const reviewRules = (h: H, editor: Editor) => {
  const rows = websiteRows(editor.domains, editor.urlPatterns);
  return h.div.class('fixed-rules').children(
    rows.length === 0 ? false : h.h4('Websites'),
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
    summaryLine(h, 'Adult websites', editor.blocksAdultWebsites ? 'Blocked' : 'Not blocked'),
  );
};

const commitmentStep = (h: H, model: Model, editor: Editor) => {
  const breaks = editor.protectionMode === 'softLock';
  return section(h, editor.name.trim()).children(
    h.details
      .class('disclosure')
      .children(h.summary(reviewSummary(editor)), reviewRules(h, editor)),
    h.div
      .class('card-grid')
      .attrs({ role: 'group', 'aria-label': 'Plan type' })
      .children(modeCard(h, editor, 'softLock'), modeCard(h, editor, 'lockdown')),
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
          ? `The plan ends by itself after ${longDuration(editor.fixedDuration)}.`
          : 'The plan stays active until you request to end it and the wait is over.',
      ),
    protectionPanel(h, model, editor),
  );
};

const addStep = (h: H, editor: Editor) => {
  const base = editor.base!;
  return h.div
    .class('stack')
    .children(
      section(h, 'Websites').children(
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
      h.section
        .class('editor-section')
        .children(
          h.details
            .class('disclosure')
            .children(h.summary('Current rules and waits'), fixedRules(h, base)),
        ),
    );
};

const footer = (h: H, model: Model, editor: Editor) => {
  const disabled = editor.submitting || isBusy(model);
  const canWrite = canChangeBlocks(model) && !editor.submitting;
  const first = steps(editor)[0];
  const actions =
    editor.mode === 'add'
      ? [
          button(h, 'Add rules', Message.EditorSavedAdded(), {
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
                    .attrs(shortcut(model, 'Start plan', 'Enter'))
                    .disabled(disabled || !canWrite || !canStartNow(model, editor))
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
    (editor.step === 'commitment' || editor.mode === 'add') &&
      muted(
        h,
        editor.mode === 'add'
          ? 'You cannot remove rules or change waits while the plan is active.'
          : 'While the plan is active, you can add rules but not remove them. The waits stay fixed.',
      ),
    editor.validation !== undefined
      ? warningLine(h, editor.validation)
      : editor.step === 'boundaries' &&
          editor.mode !== 'add' &&
          !canContinue(editor) &&
          h.p
            .class('muted small')
            .children(
              editor.name.trim() === ''
                ? 'Enter a name, then add a website or block adult websites.'
                : 'Add a website or block adult websites.',
            ),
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
      key.key === 'Enter' &&
      (key.ctrl || key.meta) &&
      editor.mode === 'create' &&
      editor.step === 'commitment'
        ? Message.EditorSaved({ startNow: true })
        : undefined,
    )
    .children(
      h.header.class('sheet-header').children(
        h.div.class('grow stack').children(
          h.h2.id('editor-title').class('display display-1').children(headerTitle(editor)),
          editor.mode !== 'add' &&
            stepList(
              h,
              'Plan steps',
              steps(editor).map((step) => stepTitles[step]),
              steps(editor).indexOf(editor.step),
            ),
        ),
        h.button
          .attr('type', 'button')
          .class('mascot mascot-82')
          .attrs({ 'aria-label': 'Say hello to Low Light', tabindex: '-1' })
          .onMount(
            MountMascot({
              mood: 'resting',
              active: model.dialog === undefined,
              greetings: editor.greetings,
            }),
          ),
      ),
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
