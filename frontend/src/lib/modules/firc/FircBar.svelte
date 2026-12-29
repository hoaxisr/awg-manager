<!-- Шапка «Маршрутизации»: выключатель, состояние, версия и меню действий. -->
<script lang="ts">
	import EngineBar from '$lib/components/routing/EngineBar.svelte';
	import { RowMenu, RowMenuItem } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { FircStatus } from './api';
	import type { BarView } from './statusView';

	export type BarAction = 'enable' | 'disable' | 'restart' | 'upgrade' | 'save' | 'load' | 'giveBack';

	interface Props {
		status: FircStatus;
		view: BarView;
		/** Идёт своё действие или операция модуля. */
		busy: boolean;
		onaction: (kind: BarAction) => void;
	}

	let { status, view, busy, onaction }: Props = $props();

	/** Выключенную модуль не перезапускает; упавшая — включена, хотя и не работает. */
	const restartable = $derived(status.running || status.lastError !== undefined);
</script>

<EngineBar
	on={view.on}
	title={view.stopped ? m.m_firc_state_stopped() : view.on ? m.m_firc_state_on() : m.m_firc_state_off()}
	label={m.m_firc_toggle()}
	badge={view.badge}
	{busy}
	locked={view.locked || busy}
	ontoggle={(on) => onaction(on ? 'enable' : 'disable')}
>
	<span class="side">
		{#if status.version}<span>{m.m_firc_version({ version: status.version.replace(/-\d+$/, '') })}</span>{/if}
		<RowMenu ariaLabel={m.m_firc_actions()}>
			{#snippet menu(close: () => void)}
				{#if !view.readonly}
					<RowMenuItem {close} disabled={busy || !restartable} onclick={() => onaction('restart')}>{m.m_firc_restart()}</RowMenuItem>
					<RowMenuItem {close} disabled={busy} onclick={() => onaction('upgrade')}>{m.m_firc_upgrade()}</RowMenuItem>
				{/if}
				<RowMenuItem {close} title={m.m_firc_save_groups_hint()} onclick={() => onaction('save')}>
					{m.m_firc_save_groups()}
				</RowMenuItem>
				{#if !view.readonly}
					<RowMenuItem {close} disabled={busy} onclick={() => onaction('load')}>{m.m_firc_load_groups()}</RowMenuItem>
					<RowMenuItem {close} disabled={busy} divider onclick={() => onaction('giveBack')}>{m.m_firc_give_back()}</RowMenuItem>
				{/if}
			{/snippet}
		</RowMenu>
	</span>
</EngineBar>

<style>
	.side {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		margin-left: auto;
		font-size: 14px;
		color: var(--color-text-secondary);
		/* Меню — поверх закладок: у тех свой слой. */
		--dropdown-menu-z-index: var(--z-page-overlay);
	}
</style>
