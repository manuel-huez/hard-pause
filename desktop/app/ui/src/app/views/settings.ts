import { Message, type Model } from '../model.ts';
import { isBusy, isMac, serviceHealthy } from '../status.ts';
import { button, type H, heading, icon, muted, panel, spinner, summaryLine } from './common.ts';
import { devicesCard } from './devices.ts';
import { screenTimeCard } from './screen-time.ts';
import { statusCard } from './status.ts';

const adultList = (h: H, model: Model) =>
  panel(h).children(
    heading(h, 3, 'Adult website list'),
    muted(h, model.adultDb?.status ?? 'Checking the list…'),
    model.busy === 'adultList'
      ? spinner(h, 'Updating the list…')
      : button(h, 'Update list', Message.ClickedRefreshAdultList(), { disabled: isBusy(model) }),
  );

const privacy = (h: H) =>
  panel(h).children(
    heading(h, 3, 'Privacy'),
    muted(
      h,
      'No account and no tracking. Plans stay on this computer and your paired devices. Tab addresses are checked here and never uploaded.',
    ),
    h.details
      .class('disclosure small muted')
      .children(
        h.summary('Details'),
        h.p(
          'Hard Pause connects to the internet only to download updates and the adult website list, and to ask public time servers for the time. If a plan blocks adult websites, it also asks the websites you open for their adult label.',
        ),
      ),
  );

const dateTime = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });

const about = (h: H, model: Model) => {
  const healthy = serviceHealthy(model);
  const protection = model.snapshot?.protection;
  return panel(h).children(
    heading(h, 3, 'About'),
    model.appInfo !== undefined &&
      muted(h, `Hard Pause ${model.appInfo.version} (${model.appInfo.build})`),
    muted(h, 'If the check finds a new version, Hard Pause installs it.'),
    model.busy === 'update'
      ? spinner(h, 'Checking for updates…')
      : button(h, 'Check for updates', Message.ClickedCheckForUpdates(), {
          disabled: isBusy(model) || model.update !== undefined,
        }),
    h.details
      .class('disclosure')
      .children(
        h.summary('Technical details'),
        h.div
          .class('stack small-gap')
          .children(
            summaryLine(h, 'Protection', healthy ? 'Running' : 'Has a problem'),
            protection !== undefined && [
              summaryLine(
                h,
                'Protection version',
                protection.releaseVersion === undefined
                  ? 'Unknown'
                  : `${protection.releaseVersion} (${protection.releaseBuild ?? '?'})`,
              ),
              summaryLine(
                h,
                'Blocked addresses',
                model.snapshot?.blockedDomainCount === 0
                  ? 'None'
                  : protection.isEnforcing
                    ? 'Applied'
                    : 'Not applied',
              ),
              protection.lastAppliedAt !== undefined &&
                summaryLine(h, 'Last applied', dateTime.format(new Date(protection.lastAppliedAt))),
            ],
            ...(model.agent?.browsers ?? []).map((browser) =>
              summaryLine(h, browser.name, browser.status),
            ),
            ...(protection?.issues ?? []).map((issue) =>
              h.p
                .key(issue.code)
                .class('warning')
                .children(icon(h, 'warning'), h.span(issue.message)),
            ),
          ),
      ),
  );
};

export const settingsPane = (h: H, model: Model) =>
  h.div
    .class('pane')
    .children(
      heading(h, 1, 'Settings'),
      statusCard(h, model, true),
      devicesCard(h, model),
      isMac(model) && screenTimeCard(h, model),
      adultList(h, model),
      privacy(h),
      about(h, model),
    );
