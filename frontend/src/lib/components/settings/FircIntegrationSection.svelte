<script lang="ts">
	import { retainedHint } from '$lib/utils/downloadProgress';
	import { onMount } from 'svelte';
	import { api } from '$lib/api/client';
	import { fircStatus, watchFircStatus } from '$lib/stores/firc';
	import { m } from '$lib/i18n';
	import { Button, ConfirmModal, StatusDot } from '$lib/components/ui';
	import SettingsSectionLabel from './SettingsSectionLabel.svelte';
	import { Shield } from 'lucide-svelte';

	type PkgOp = 'install' | 'upgrade' | 'uninstall';

	let keep = $state<string>();
	let submitting = $state(false);
	let actionError = $state('');
	let confirm = $state<'upgrade' | 'uninstall' | null>(null);
	let checking = $state(false);

	// Ход операции и её итог приходят подсказкой firc (начало и конец операции).
	onMount(() => watchFircStatus());

	const st = $derived($fircStatus);
	const busy = $derived(submitting || checking || st?.op.busy === true);
	// Не проверяли или проверка не удалась — «Обновить» доступна, как раньше.
	const upToDate = $derived(Boolean(st?.latestVersion) && !st?.updateAvailable && !st?.op.pending);
	const stateLabel = $derived.by(() => {
		if (!st) return m.firc_runtime_loading();
		if (st.op.busy) {
			if (st.op.busyAction === 'upgrade') return m.firc_runtime_upgrading();
			if (st.op.busyAction === 'uninstall') return m.firc_runtime_removing();
			return m.firc_runtime_installing();
		}
		switch (st.state) {
			case 'absent': return m.firc_runtime_absent();
			case 'unsupported': return m.firc_pkg_state_unsupported();
			default: return st.running ? m.firc_runtime_running() : m.firc_runtime_installed();
		}
	});

	async function check() {
		checking = true;
		actionError = '';
		try {
			fircStatus.set(await api.fircCheckUpdate());
		} catch (e) {
			actionError = e instanceof Error ? e.message : String(e);
		} finally {
			checking = false;
		}
	}

	async function act(action: PkgOp) {
		confirm = null;
		if (busy) return;
		submitting = true;
		actionError = '';
		try {
			if (action === 'upgrade' && keep) await api.fircPackageOp(action, keep);
			else await api.fircPackageOp(action);
		} catch (e) {
			actionError = e instanceof Error ? e.message : String(e);
		} finally {
			submitting = false;
		}
	}
</script>

<div class="settings-block">
	<div class="card">
		<SettingsSectionLabel label="AWGM Route" icon={Shield} tone="purple" header />
		<div class="setting-row firc-header-row">
			<div class="firc-status-line">
				<StatusDot variant={st?.running ? 'success' : st?.state === 'unsupported' ? 'error' : 'muted'} />
				<span class="firc-state-label">{stateLabel}</span>
				{#if st?.version}<span class="firc-version">{st.version}</span>{/if}
			</div>
			{#if st}
				<div class="firc-actions-row">
					{#if st.state === 'absent'}
						<Button size="sm" onclick={() => act('install')} disabled={busy}>{m.firc_runtime_install()}</Button>
					{:else if st.version}
						<Button size="sm" variant="secondary" onclick={check} disabled={busy}>{m.firc_runtime_check()}</Button>
						<Button size="sm" onclick={() => { keep = st?.op.keepChoiceId; confirm = 'upgrade'; }} disabled={busy || upToDate}>{st?.op.keepChoiceId ? m.firc_keep_choice() : m.firc_runtime_upgrade()}</Button>
						<Button size="sm" variant="outline-danger" onclick={() => (confirm = 'uninstall')} disabled={busy || st.selected}>
							{m.firc_runtime_remove()}
						</Button>
					{/if}
				</div>
			{/if}
		</div>
		{#if st?.op.pending}
   <div class="setting-row text-danger">{st.op.keepChoiceId ? m.firc_keep_choice_hint() : m.firc_upgrade_pending()}</div>
  {:else if st?.checkError}
			<div class="setting-row text-danger" role="alert">{m.firc_runtime_check_failed({ error: st.checkError })}</div>
		{:else if st?.latestVersion}
			<div class="setting-row text-secondary">
				{st.updateAvailable ? m.firc_runtime_update_available({ version: st.latestVersion }) : m.firc_runtime_up_to_date()}
			</div>
		{/if}
		{#if st?.op.busy}
			<div class="setting-row"><progress class="op-progress" max="1" value={st.op.progress} aria-label={stateLabel}></progress></div>
		{/if}
		{#if actionError || st?.op.error}
			<div class="setting-row text-danger" role="alert">{actionError || st?.op.error} {actionError ? '' : retainedHint({ body: { data: st?.op.download } })}</div>
		{/if}
		{#if st?.state === 'ready' && st.selected}
			<div class="setting-row text-secondary">{m.firc_runtime_dependency_warning()}</div>
		{:else if st?.state === 'absent'}
			<div class="setting-row text-secondary">{m.firc_runtime_activation_note()}</div>
		{/if}
	</div>
</div>

{#if confirm === 'uninstall'}
	<ConfirmModal open title={m.firc_runtime_remove()} message={m.firc_runtime_remove_confirm()} secondary={m.firc_runtime_config_preserved()} confirmLabel={m.firc_runtime_remove()} cancelLabel={m.common_cancel()} variant="danger" onConfirm={() => act('uninstall')} onClose={() => (confirm = null)} />
{:else if confirm === 'upgrade'}
	<ConfirmModal open title={m.firc_runtime_upgrade_confirm_title()} message={keep ? m.firc_keep_choice_hint() : st?.running ? m.firc_runtime_upgrade_confirm_active() : m.firc_runtime_upgrade_confirm_idle()} confirmLabel={keep ? m.firc_keep_choice() : m.firc_runtime_upgrade()} cancelLabel={m.common_cancel()} variant="primary" onConfirm={() => act('upgrade')} onClose={() => (confirm = null)} />
{/if}

<style>
	.firc-header-row {
		flex-direction: column;
		align-items: stretch;
		justify-content: flex-start;
		gap: 0.625rem;
	}

	.firc-header-row > .firc-status-line {
		flex: 0 0 auto;
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.375rem 0.5rem;
		min-width: 0;
	}

	.firc-state-label {
		font-weight: 500;
		color: var(--color-text-primary);
	}

	.firc-version {
		font-family: var(--font-mono);
		font-size: 0.8125rem;
		color: var(--color-text-secondary);
		overflow-wrap: anywhere;
		min-width: 0;
	}

	.firc-actions-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.5rem;
	}
</style>
