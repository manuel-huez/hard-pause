import { MockPlans, type PlanRequest, Refusal } from './MockPlans.ts';

// Answers service calls with the same JSON as the real service.

interface Request extends PlanRequest {
  readonly replaceForeign?: boolean;
  readonly safeSearch?: boolean;
}

interface MockServiceOptions {
  readonly mac: boolean;
  readonly timeScale: number;
  readonly screenTimeOn: () => boolean;
  readonly onRulesChanged: () => void;
}

const otherDevice = { id: 'mock-mac', name: 'Studio MacBook', platform: 'mac' };

const foreignPolicies = {
  error: {
    code: 'foreign_policies',
    message: 'Another program set browser policies that Hard Pause needs to change.',
    foreignPolicies: [
      { browser: 'Google Chrome', policy: 'IncognitoModeAvailability', value: '0' },
    ],
  },
};

export class MockService {
  readonly plans: MockPlans;
  readonly #options: MockServiceOptions;
  #policies: 'inactive' | 'active' | 'waitingForFullUnlock' | 'readyForRelease' = 'inactive';
  #safeSearch = false;
  #paired = false;
  #pairing: 'compare' | 'confirmed' | undefined;

  constructor(options: MockServiceOptions) {
    this.#options = options;
    this.plans = new MockPlans(options.timeScale);
  }

  call(op: string, payload: unknown, at: number): unknown {
    if (this.plans.reconcile(at)) this.#options.onRulesChanged();
    if (this.#policies === 'waitingForFullUnlock' && !this.plans.hardPauseActive()) {
      this.#policies = 'readyForRelease';
    }
    try {
      return this.#answer(op, (payload ?? {}) as Request, at);
    } catch (error) {
      if (!(error instanceof Refusal)) throw error;
      return { error: { code: error.code, message: error.message } };
    }
  }

  #answer(op: string, request: Request, at: number): unknown {
    switch (op) {
      case 'list':
        return this.plans.snapshot(at);
      case 'create':
        return this.#changePlan(request, at, () => this.plans.create(request));
      case 'update':
        return this.#changePlan(request, at, () => this.plans.update(request));
      case 'delete':
        return this.#changePlan(request, at, () => this.plans.delete(request));
      case 'activate':
        return this.#changePlan(request, at, () =>
          this.plans.activate(request, at, this.#strongRulesOn()),
        );
      case 'requestBreak':
        return this.#changePlan(request, at, () => this.plans.requestBreak(request, at));
      case 'requestEnd':
        return this.#changePlan(request, at, () => this.plans.requestEnd(request, at));
      case 'cancelBreak':
        return this.#changePlan(request, at, () => this.plans.cancelBreak(request));
      case 'browserProtectionStatus':
        return this.#browserProtection();
      case 'beginBrowserProtectionSetup':
        return this.#setUpPolicies(request);
      case 'requestBrowserProtectionEnd':
        this.#policies = this.plans.hardPauseActive() ? 'waitingForFullUnlock' : 'readyForRelease';
        return this.#browserProtection();
      case 'releaseBrowserProtection':
        return this.#releasePolicies();
      case 'syncStatus':
        if (this.#pairing === 'confirmed') {
          this.#pairing = undefined;
          this.#paired = true;
        }
        return this.#sync(at);
      case 'beginPairing':
        this.#pairing = 'compare';
        return this.#sync(at);
      case 'confirmPairing':
        this.#pairing = 'confirmed';
        return this.#sync(at);
      case 'cancelPairing':
        this.#pairing = undefined;
        return this.#sync(at);
      case 'removeDevice':
        this.#paired = false;
        return this.#sync(at);
      default:
        throw new Refusal('service_error', `Unknown operation ${op}.`);
    }
  }

  #changePlan(request: Request, at: number, change: () => void) {
    change();
    if (this.plans.isActive(request.id)) this.#options.onRulesChanged();
    return this.plans.snapshot(at);
  }

  #strongRulesOn() {
    return this.#options.mac ? this.#options.screenTimeOn() : this.#policies === 'active';
  }

  #setUpPolicies(request: Request) {
    if (this.#policies !== 'inactive') return this.#browserProtection();
    if (!request.replaceForeign) return foreignPolicies;
    this.#policies = 'active';
    this.#safeSearch = request.safeSearch ?? false;
    return this.#browserProtection();
  }

  #releasePolicies() {
    if (this.#policies !== 'readyForRelease') {
      throw new Refusal('invalid_state', 'Browser protection policies are still needed by a plan.');
    }
    this.#policies = 'inactive';
    this.#safeSearch = false;
    return this.#browserProtection();
  }

  #browserProtection() {
    const applied = this.#policies !== 'inactive';
    return {
      browserProtection: {
        phase: this.#policies,
        fullUnlockDelay: 0,
        enforcesSafeSearch: this.#safeSearch,
        browsers: [
          { id: 'msedge', name: 'Microsoft Edge', applied },
          { id: 'chrome', name: 'Google Chrome', applied },
        ],
        issues: [],
      },
    };
  }

  #sync(at: number) {
    const peer = {
      ...otherDevice,
      state: 'synced',
      lastSyncedAt: at / 1000,
      waitingBlockIDs: this.plans.waitingToEnd(),
    };
    return {
      sync: {
        device: this.#options.mac
          ? { id: 'mock-this', name: 'My Mac', platform: 'mac' }
          : { id: 'mock-this', name: 'DESKTOP-4K2', platform: 'windows' },
        peers: this.#paired ? [peer] : [],
        nearby: this.#paired ? [] : [otherDevice],
        ...(this.#pairing && {
          pairing: { device: otherDevice, stage: this.#pairing, code: '482913' },
        }),
      },
    };
  }
}
