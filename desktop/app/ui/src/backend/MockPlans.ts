import { validateDraft } from '../domain/editor.ts';

// The plan lifecycle of core/rust/src/lifecycle.rs, in memory.

interface WireDraft {
  readonly name: string;
  readonly rules: {
    readonly blockedDomains: ReadonlyArray<string>;
    readonly blockedAdultDomains: ReadonlyArray<string>;
    readonly blockedURLPatterns: ReadonlyArray<string>;
    readonly allowedDomains: ReadonlyArray<string>;
    readonly blocksAdultWebsites: boolean;
  };
  readonly protectionMode: 'softLock' | 'lockdown';
  readonly breakDelay: number;
  readonly fullUnlockDelay: number;
  readonly breakDuration: number;
  readonly elapsedDuration?: number;
}

interface Activation {
  readonly startedAt: number;
  pending?: { readonly kind: 'breakAccess' | 'fullUnlock'; readonly readyAt: number };
  breakEndsAt?: number;
}

interface Plan {
  readonly id: string;
  revision: number;
  draft: WireDraft;
  activation?: Activation;
}

export interface PlanRequest {
  readonly id?: string;
  readonly expectedRevision?: number;
  readonly draft?: unknown;
}

/** An error that the service would answer with. */
export class Refusal extends Error {
  readonly code: string;
  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

const checkedDraft = (input: unknown): WireDraft => {
  const draft = input as WireDraft;
  const checked = {
    ...draft,
    name: draft.name.trim(),
    rules: {
      ...draft.rules,
      allowedDomains: draft.rules.allowedDomains ?? [],
      blocksAdultWebsites: draft.rules.blocksAdultWebsites ?? false,
    },
  };
  const problem = validateDraft(checked);
  if (problem !== undefined) throw new Refusal('invalid_state', problem);
  return checked;
};

const superset = (next: ReadonlyArray<string>, previous: ReadonlyArray<string>) =>
  previous.every((value) => next.includes(value));

/** `includes_all_rules` plus fixed name, mode and delays. */
const onlyGrows = (next: WireDraft, previous: WireDraft) =>
  next.name === previous.name &&
  next.protectionMode === previous.protectionMode &&
  next.breakDelay === previous.breakDelay &&
  next.fullUnlockDelay === previous.fullUnlockDelay &&
  next.breakDuration === previous.breakDuration &&
  next.elapsedDuration === previous.elapsedDuration &&
  superset(next.rules.blockedDomains, previous.rules.blockedDomains) &&
  superset(next.rules.blockedURLPatterns, previous.rules.blockedURLPatterns) &&
  superset(previous.rules.allowedDomains, next.rules.allowedDomains) &&
  (!previous.rules.blocksAdultWebsites || next.rules.blocksAdultWebsites);

const immutable = () =>
  new Refusal(
    'active_block_immutable',
    'You can only add rules to an active plan. You cannot delete it.',
  );

export class MockPlans {
  readonly #plans: Array<Plan> = [];
  readonly #scale: number;
  #nextId = 1;

  constructor(scale: number) {
    this.#scale = scale;
  }

  hardPauseActive() {
    return this.#plans.some((plan) => plan.activation && plan.draft.protectionMode === 'lockdown');
  }

  waitingToEnd() {
    return this.#plans
      .filter((plan) => plan.activation?.pending?.kind === 'fullUnlock')
      .map((plan) => plan.id);
  }

  /** Applies natural ends, ready requests and finished breaks. Tells if a plan changed. */
  reconcile(at: number) {
    return this.#plans.map((plan) => this.#reconcilePlan(plan, at)).includes(true);
  }

  #reconcilePlan(plan: Plan, at: number) {
    const { activation, draft } = plan;
    if (activation === undefined) return false;
    const elapsed = this.#elapsed(activation, at);
    const ready = activation.pending !== undefined && elapsed >= activation.pending.readyAt;
    if (
      elapsed >= (draft.elapsedDuration ?? Infinity) ||
      (ready && activation.pending?.kind === 'fullUnlock')
    ) {
      plan.activation = undefined;
      plan.revision += 1;
      return true;
    }
    if (ready) {
      activation.breakEndsAt = activation.pending!.readyAt + draft.breakDuration;
      activation.pending = undefined;
    }
    const breakOver = elapsed >= (activation.breakEndsAt ?? Infinity);
    if (breakOver) activation.breakEndsAt = undefined;
    return ready || breakOver;
  }

  #elapsed(activation: Activation, at: number) {
    return ((at - activation.startedAt) / 1000) * this.#scale;
  }

  #phase({ activation, draft }: Plan, at: number) {
    if (activation === undefined) return { inactive: {} };
    const elapsed = this.#elapsed(activation, at);
    const left = (value: number) => Math.max(0, (value - elapsed) / this.#scale);
    const natural =
      draft.elapsedDuration === undefined
        ? {}
        : { naturalEndRemaining: left(draft.elapsedDuration) };
    const { pending, breakEndsAt } = activation;
    if (breakEndsAt !== undefined) {
      const unlock = pending && { fullUnlockRemaining: left(pending.readyAt) };
      return { breakActive: { remaining: left(breakEndsAt), ...unlock, ...natural } };
    }
    if (pending === undefined) return { active: natural };
    const wait = { remaining: left(pending.readyAt), ...natural };
    return pending.kind === 'breakAccess'
      ? { waitingForBreak: wait }
      : { waitingForFullUnlock: wait };
  }

  snapshot(at: number) {
    const active = this.#plans.filter((plan) => plan.activation !== undefined);
    const blockedDomains = active
      .filter((plan) => plan.activation?.breakEndsAt === undefined)
      .flatMap(({ draft: { rules } }) =>
        rules.blockedDomains.filter((domain) => !rules.allowedDomains.includes(domain)),
      );
    const generatedAt = at / 1000 - 978_307_200;
    return {
      snapshot: {
        generatedAt,
        blocks: this.#plans.map((plan) => ({
          id: plan.id,
          revision: plan.revision,
          draft: plan.draft,
          phase: this.#phase(plan, at),
        })),
        effectiveRestrictions: {
          blockedDomains: [...new Set(blockedDomains)].sort(),
          blockedURLPatterns: [],
          contributingBlockIDs: active.map((plan) => plan.id).sort(),
        },
        protection: {
          serviceVersion: '19',
          releaseVersion: '0.3.0',
          releaseBuild: '300',
          isEnforcing: true,
          lastAppliedAt: generatedAt,
          issues: [],
        },
      },
    };
  }

  isActive(id: string | undefined) {
    return this.#plans.some((plan) => plan.id === id && plan.activation !== undefined);
  }

  anyActive() {
    return this.#plans.some((plan) => plan.activation !== undefined);
  }

  #find(id: string | undefined) {
    const plan = this.#plans.find((item) => item.id === id);
    if (plan === undefined) throw new Refusal('block_not_found', 'This plan no longer exists.');
    return plan;
  }

  #findRevision(request: PlanRequest) {
    const plan = this.#find(request.id);
    if (plan.revision !== request.expectedRevision) {
      throw new Refusal('revision_conflict', 'The plan changed. Look at it again, then try again.');
    }
    return plan;
  }

  create(request: PlanRequest) {
    const draft = checkedDraft(request.draft);
    if (this.#plans.length >= 128) {
      throw new Refusal('block_limit', 'You can save up to 128 plans.');
    }
    const id = `00000000-0000-4000-8000-${String(this.#nextId++).padStart(12, '0')}`;
    this.#plans.push({ id, revision: 1, draft });
  }

  update(request: PlanRequest) {
    const plan = this.#findRevision(request);
    const draft = checkedDraft(request.draft);
    if (plan.activation && !onlyGrows(draft, plan.draft)) throw immutable();
    plan.draft = draft;
    plan.revision += 1;
  }

  delete(request: PlanRequest) {
    const plan = this.#findRevision(request);
    if (plan.activation) throw immutable();
    this.#plans.splice(this.#plans.indexOf(plan), 1);
  }

  activate(request: PlanRequest, at: number, protectionOn: boolean) {
    const plan = this.#findRevision(request);
    if (plan.activation) throw immutable();
    if (plan.draft.protectionMode === 'lockdown' && !protectionOn) {
      throw new Refusal('service_error', 'Set up Screen Time before starting a Hard Pause plan.');
    }
    plan.activation = { startedAt: at };
    plan.revision += 1;
  }

  #requestable(id: string | undefined) {
    const plan = this.#find(id);
    const { activation } = plan;
    if (activation === undefined) throw new Refusal('block_inactive', 'This plan is not active.');
    if (activation.pending !== undefined) {
      throw new Refusal('request_pending', 'This plan already has a request that is waiting.');
    }
    return { plan, activation };
  }

  requestBreak(request: PlanRequest, at: number) {
    const { plan, activation } = this.#requestable(request.id);
    if (plan.draft.protectionMode === 'lockdown') {
      throw new Refusal('invalid_state', 'Hard Pause plans do not allow breaks.');
    }
    if (activation.breakEndsAt !== undefined) {
      throw new Refusal('break_active', 'A break is already active.');
    }
    const readyAt = this.#elapsed(activation, at) + plan.draft.breakDelay;
    activation.pending = { kind: 'breakAccess', readyAt };
    plan.revision += 1;
  }

  requestEnd(request: PlanRequest, at: number) {
    const { plan, activation } = this.#requestable(request.id);
    const readyAt = this.#elapsed(activation, at) + plan.draft.fullUnlockDelay;
    activation.pending = { kind: 'fullUnlock', readyAt };
    plan.revision += 1;
  }

  cancelBreak(request: PlanRequest) {
    const plan = this.#find(request.id);
    if (plan.activation?.pending?.kind !== 'breakAccess') {
      throw new Refusal('break_request_not_pending', 'No break request is waiting.');
    }
    plan.activation.pending = undefined;
    plan.revision += 1;
  }
}
