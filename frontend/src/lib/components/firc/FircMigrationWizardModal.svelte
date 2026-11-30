<script lang="ts">
  import { untrack } from 'svelte';
  import { api } from '$lib/api/client';
  import type {
    FircEnginePurgeResult,
    FircInstallStatus,
    FircSnapshotMeta,
  } from '$lib/types/firc';
  import { m } from '$lib/i18n';
  import { acquireFircStatusWatch, fircForeign, fircStatus, reloadFircAll } from '$lib/stores/firc';
  import { reloadSettings } from '$lib/stores/settings';
  import { singboxRouter } from '$lib/stores/singboxRouter';
  import { singboxStatus, singboxTunnels } from '$lib/stores/singbox';
  import { subscriptionsStore, subscriptionGroupsStore } from '$lib/stores/subscriptions';
  import { awg3Tunnels } from '$lib/stores/awg3';
  import { tunnels } from '$lib/stores/tunnels';
  import {
    fircMigrationModalOpen,
    closeFircMigrationModal,
    notifyFircMigrationApplied,
  } from '$lib/stores/fircMigrationModal';
  import { LoadingSpinner } from '$lib/components/layout';
  import { Modal, Button } from '$lib/components/ui';
  import { notifications } from '$lib/stores/notifications';
  import './fircMigrationShared.css';
  import FircForeignNotice from './FircForeignNotice.svelte';
  import FircMigrationEngineStrip from './FircMigrationEngineStrip.svelte';
  import FircMigrationExecNotice from './FircMigrationExecNotice.svelte';
  import FircMigrationSnapshotsTab from './FircMigrationSnapshotsTab.svelte';
  import {
    engineLabel,
    purgeItemsSummary,
    purgeNotice,
    restoreNotice,
    type ExecNotice,
    type MigrationEngine,
  } from './fircMigrationNotices';

  let { onApplied }: { onApplied?: () => void } = $props();

  let isOpen = $derived($fircMigrationModalOpen);

  let loadingOverview = $state(false);
  let activeEngine = $state<string>('sing-box');
  let fircRunning = $state(false);
  let fircInstalled = $state(true);
  let singboxRunning = $state(true);
  let singboxInstalled = $state(true);
  let singboxTunnelsCount = $state(0);
  let singboxSubscriptionsCount = $state(0);
  let fircTunnelsCount = $state(0);
  let fircGroupsCount = $state(0);
  let installStatus = $state<FircInstallStatus | null>(null);
  // Свежий статус важнее снимка на момент открытия: сторонний firc могли
  // поставить или снять, пока окно открыто.
  let foreign = $derived($fircForeign === undefined ? installStatus?.foreign : ($fircForeign ?? undefined));
  let overviewFailed = $state(false);
  let overviewLoaded = $state(false);
  let overviewReady = $derived(overviewLoaded && installStatus !== null);
  let installingRuntime = $state(false);
  let installingSingbox = $state(false);
  let purgingEngine = $state<MigrationEngine | null>(null);
  let confirmPurgeEngine = $state<MigrationEngine | null>(null);
  let runtimeMissing = $derived(
    installStatus !== null && (!installStatus.fircdPresent || !installStatus.tunvlessPresent),
  );
  let fircMissing = $derived(!fircInstalled || runtimeMissing);
  let singboxMissing = $derived(!singboxInstalled);
  let canPurgeSingbox = $derived(
    activeEngine === 'firc' &&
      (singboxInstalled || singboxTunnelsCount > 0 || singboxSubscriptionsCount > 0),
  );
  let canPurgeFirc = $derived(
    activeEngine === 'sing-box' &&
      (fircInstalled || fircTunnelsCount > 0 || fircGroupsCount > 0),
  );
  let lastExecutionNotice = $state<ExecNotice | null>(null);

  // Snapshots state
  let snapshots = $state<FircSnapshotMeta[]>([]);
  let snapLabelInput = $state('');
  let snapCreating = $state(false);
  let snapRestoringId = $state<string | null>(null);
  let snapDeletingId = $state<string | null>(null);
  let snapConfirmRestoreId = $state<string | null>(null);

  // Sequence counters to discard stale async responses
  let overviewReqSeq = 0;
  let isBusy = $derived(
    loadingOverview ||
      installingRuntime ||
      installingSingbox ||
      purgingEngine !== null ||
      Boolean(installStatus?.busy) ||
      snapCreating ||
      snapRestoringId !== null ||
      snapDeletingId !== null,
  );

  const errorText = (e: unknown, fallback: string) => (e instanceof Error ? e.message : undefined) ?? fallback;

  /** Перечитать всё, что могла поменять миграция, установка или восстановление. */
  function reloadAfterChange() {
    return Promise.allSettled([
      reloadFircAll(),
      reloadSettings(),
      singboxRouter.reloadSettings(),
      singboxStatus.refetch(),
      singboxTunnels.refetch(),
      subscriptionsStore.refetch(),
      subscriptionGroupsStore.refetch(),
      awg3Tunnels.refetch(),
      tunnels.refetch(),
      loadFullWizardData(),
    ]);
  }

  async function installFircRuntimeFromModal() {
    if (isBusy || !installStatus?.available) return;
    installingRuntime = true;
    try {
      await api.fircInstall();
      const deadline = Date.now() + 90_000;
      while (Date.now() < deadline) {
        const next = await api.fircGetInstallStatus().catch(() => null);
        if (next) {
          installStatus = next;
          if (!next.busy) {
            if (next.fircdPresent && next.tunvlessPresent) {
              await Promise.allSettled([reloadFircAll(), reloadSettings(), loadFullWizardData()]);
              notifications.success(m.firc_runtime_installed());
            } else if (next.error) {
              notifications.error(next.error);
            }
            break;
          }
        }
        await new Promise((r) => setTimeout(r, 1500));
      }
    } catch (e: unknown) {
      notifications.error(e instanceof Error ? e.message : m.firc_runtime_unavailable());
    } finally {
      installingRuntime = false;
    }
  }

  async function installSingboxFromModal() {
    if (isBusy) return;
    installingSingbox = true;
    try {
      await api.singboxInstall();
      await Promise.allSettled([
        reloadFircAll(),
        reloadSettings(),
        singboxRouter.reloadSettings(),
        singboxStatus.refetch(),
        singboxTunnels.refetch(),
        subscriptionsStore.refetch(),
        subscriptionGroupsStore.refetch(),
        awg3Tunnels.refetch(),
        loadFullWizardData(),
      ]);
      notifyFircMigrationApplied();
      onApplied?.();
      notifications.success(m.firc_migration_singbox_installed());
    } catch (e: unknown) {
      notifications.error(e instanceof Error ? e.message : m.firc_migration_singbox_install_failed());
    } finally {
      installingSingbox = false;
    }
  }

  function snapRequiresMissingEngine(snap: FircSnapshotMeta): MigrationEngine | null {
    const eng = (snap.activeEngine || '').toLowerCase();
    if (eng === 'sing-box' && singboxMissing) return 'sing-box';
    if (eng === 'firc' && fircMissing) return 'firc';
    return null;
  }

  async function handlePurgeInactiveEngine(engine: MigrationEngine) {
    if (isBusy) return;
    if (confirmPurgeEngine !== engine) {
      confirmPurgeEngine = engine;
      return;
    }
    purgingEngine = engine;
    lastExecutionNotice = null;
    try {
      const res: FircEnginePurgeResult = await api.fircPurgeEngine(engine);
      confirmPurgeEngine = null;
      await reloadAfterChange();
      notifyFircMigrationApplied();
      onApplied?.();
      lastExecutionNotice = purgeNotice(engine, res, activeEngine);
      notifications.success(
        m.firc_migration_purge_done({ engine: engineLabel(engine), items: purgeItemsSummary(engine, res) }),
      );
    } catch (e: unknown) {
      notifications.error(e instanceof Error ? e.message : m.firc_migration_purge_failed({ engine }));
    } finally {
      purgingEngine = null;
    }
  }

  async function loadFullWizardData() {
    const seq = ++overviewReqSeq;
    loadingOverview = true;
    try {
      const [ov, nextInstallStatus] = await Promise.all([
        api.fircGetMigrationState(),
        api.fircGetInstallStatus().catch(() => null),
      ]);
      if (seq !== overviewReqSeq) return;
      // Открытие окна прошлый ответ не оставляет; перечитывание посреди работы —
      // оставляет, чтобы сбой запроса не стёр показанный итог операции.
      overviewFailed = nextInstallStatus === null && !overviewLoaded;
      if (nextInstallStatus !== null) {
        installStatus = nextInstallStatus;
      }
      activeEngine = ov.activeEngine || 'sing-box';
      if (nextInstallStatus?.foreign) return; // разделы заменяет пояснение о стороннем firc
      fircRunning = Boolean(ov.fircRunning);
      singboxRunning = Boolean(ov.singboxRunning);
      fircInstalled =
        ov.fircInstalled ??
        (nextInstallStatus !== null
          ? nextInstallStatus.fircdPresent && nextInstallStatus.tunvlessPresent
          : true);
      singboxInstalled = ov.singboxInstalled ?? true;
      singboxTunnelsCount = ov.singboxTunnelsCount ?? 0;
      singboxSubscriptionsCount = ov.singboxSubscriptionsCount ?? 0;
      fircTunnelsCount = ov.fircTunnelsCount ?? 0;
      fircGroupsCount = ov.fircGroupsCount ?? 0;
      snapshots = ov.snapshots ?? [];
    } catch (e: unknown) {
      if (seq === overviewReqSeq) {
        overviewFailed = !overviewLoaded;
        notifications.error(errorText(e, m.firc_migration_load_failed()));
      }
    } finally {
      if (seq === overviewReqSeq) {
        loadingOverview = false;
        overviewLoaded = !overviewFailed;
      }
    }
  }

  $effect(() => {
    if (isOpen) {
      lastExecutionNotice = null;
      snapConfirmRestoreId = null;
      confirmPurgeEngine = null;
      installStatus = null;
      overviewFailed = false;
      overviewLoaded = false;
      void loadFullWizardData();
      return acquireFircStatusWatch();
    }
  });

  // Сторонний firc ушёл при открытом окне: данных для разделов ещё нет.
  let wasForeign = false;
  $effect(() => {
    const now = Boolean($fircForeign); // не foreign: тот гаснет и на каждом открытии
    if (isOpen && wasForeign && !now) void untrack(() => loadFullWizardData());
    wasForeign = now;
  });

  function handleCloseModal() {
    if (isBusy) return;
    closeFircMigrationModal();
  }

  // ── System Snapshots ──

  async function handleCreateSnapshot() {
    if (isBusy) return;
    snapCreating = true;
    try {
      const created = await api.fircCreateSnapshot(snapLabelInput.trim());
      snapLabelInput = '';
      snapshots = [created, ...snapshots.filter((s) => s.id !== created.id)];
      notifications.success(m.firc_migration_snap_create_done({ label: created.label, id: created.id }));
    } catch (e: unknown) {
      notifications.error(errorText(e, m.firc_migration_snap_create_failed()));
    } finally {
      snapCreating = false;
    }
  }

  async function handleRestoreSnapshot(snap: FircSnapshotMeta) {
    if (isBusy) return;
    const missingEng = snapRequiresMissingEngine(snap);
    if (missingEng) {
      notifications.error(m.firc_migration_restore_need_engine({ engine: engineLabel(missingEng) }));
      return;
    }
    if (snapConfirmRestoreId !== snap.id) {
      snapConfirmRestoreId = snap.id;
      return;
    }
    snapRestoringId = snap.id;
    lastExecutionNotice = null;
    try {
      const restored = await api.fircRestoreSnapshot(snap.id, true);
      snapConfirmRestoreId = null;
      await reloadAfterChange();
      notifyFircMigrationApplied();
      onApplied?.();

      lastExecutionNotice = restoreNotice(restored);
      if (restored.postActionError || restored.recoveryRequired) {
        notifications.error(
          m.firc_migration_restore_post_failed({
            engine: restored.activeEngine,
            error: restored.postActionError ?? '',
          }),
        );
      } else {
        notifications.success(
          m.firc_migration_restore_done({ label: restored.label, engine: restored.activeEngine }),
        );
      }
    } catch (e: unknown) {
      notifications.error(errorText(e, m.firc_migration_restore_failed()));
    } finally {
      snapRestoringId = null;
    }
  }

  async function handleDeleteSnapshot(id: string) {
    if (isBusy) return;
    snapDeletingId = id;
    try {
      await api.fircDeleteSnapshot(id);
      snapshots = snapshots.filter((s) => s.id !== id);
      if (snapConfirmRestoreId === id) {
        snapConfirmRestoreId = null;
      }
      notifications.info(m.firc_migration_snap_deleted());
    } catch (e: unknown) {
      notifications.error(errorText(e, m.firc_migration_snap_delete_failed()));
    } finally {
      snapDeletingId = null;
    }
  }
</script>

<Modal open={isOpen} onclose={handleCloseModal} title={m.firc_migration_title()} width="740px">
  {#if foreign}
  <FircForeignNotice {foreign} selected={$fircStatus?.selected ?? activeEngine === 'firc'} bare />
  {:else if overviewFailed}
  <p class="wiz-loading" role="alert">{m.firc_migration_load_failed()}</p>
  {:else if !overviewReady}
  <div class="wiz-loading"><LoadingSpinner /></div>
  {:else}
  <div class="firc-mig-body">
    <FircMigrationEngineStrip
      {activeEngine}
      {isBusy}
      {singboxMissing}
      {singboxRunning}
      {singboxTunnelsCount}
      {singboxSubscriptionsCount}
      {fircMissing}
      {fircRunning}
      {fircTunnelsCount}
      {fircGroupsCount}
      {canPurgeSingbox}
      {canPurgeFirc}
      {confirmPurgeEngine}
      {purgingEngine}
      {installingSingbox}
      {installingRuntime}
      {installStatus}
      oninstallSingbox={installSingboxFromModal}
      oninstallFirc={installFircRuntimeFromModal}
      onpurge={handlePurgeInactiveEngine}
      oncancelPurge={() => (confirmPurgeEngine = null)}
    />

    {#if lastExecutionNotice}
      <FircMigrationExecNotice notice={lastExecutionNotice} />
    {/if}

    {#if loadingOverview}
      <div class="wiz-loading">{m.firc_migration_loading()}</div>
    {:else}
      <FircMigrationSnapshotsTab
        {snapshots}
        {isBusy}
        {singboxMissing}
        {fircMissing}
        {installingSingbox}
        {installingRuntime}
        {installStatus}
        bind:labelInput={snapLabelInput}
        creating={snapCreating}
        restoringId={snapRestoringId}
        deletingId={snapDeletingId}
        bind:confirmRestoreId={snapConfirmRestoreId}
        missingEngineFor={snapRequiresMissingEngine}
        oninstallSingbox={installSingboxFromModal}
        oninstallFirc={installFircRuntimeFromModal}
        oncreate={handleCreateSnapshot}
        onrestore={handleRestoreSnapshot}
        ondelete={handleDeleteSnapshot}
      />
    {/if}
  </div>
  {/if}

  {#snippet actions()}
    <Button variant="ghost" size="sm" disabled={isBusy} onclick={handleCloseModal}>{m.common_close()}</Button>
  {/snippet}
</Modal>

<style>
  .firc-mig-body {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .wiz-loading {
    padding: 28px;
    text-align: center;
    font-size: 13px;
    color: var(--text-secondary);
  }
</style>
