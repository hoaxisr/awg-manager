<script lang="ts">
	// Полоса над экраном: состояние, поиск, размер шрифта, меню «⋯» (B34, B35).
	import { tick } from 'svelte';
	import { m } from '$lib/i18n';
	import { Maximize, Minimize, Search } from 'lucide-svelte';
	import { IconButton, Input, RowMenu, RowMenuItem, StatusDot, type StatusDotVariant } from '$lib/components/ui';
	import { FONT_MAX, FONT_MIN, type SecretKind } from './prefs';
	import type { Phase } from './protocol';

	interface Props {
		phase: Phase;
		/** Узкий экран: без поиска, полного экрана и подсказок о клавишах. */
		narrow: boolean;
		fontSize: number;
		full: boolean;
		/** Логин или пароль сохранён в этой вкладке. */
		hasSecrets: boolean;
		onfind: (text: string) => boolean;
		onfull: () => void;
		onfont: (size: number) => void;
		onpaste: () => void;
		onsecret: (kind: SecretKind) => void;
		onforget: () => void;
		onclear: () => void;
		onrestart: () => void;
	}

	let {
		phase,
		narrow,
		fontSize,
		full,
		hasSecrets,
		onfind,
		onfull,
		onfont,
		onpaste,
		onsecret,
		onforget,
		onclear,
		onrestart,
	}: Props = $props();

	const STATE: Record<Phase, [StatusDotVariant, () => string]> = {
		connecting: ['warning', m.m_terminal_state_connecting],
		connected: ['success', m.m_terminal_state_connected],
		lost: ['error', m.m_terminal_state_lost],
		elsewhere: ['muted', m.m_terminal_state_elsewhere],
		taken: ['muted', m.m_terminal_state_elsewhere],
		closed: ['muted', m.m_terminal_state_ended],
		ended: ['muted', m.m_terminal_state_ended],
		noLogin: ['error', m.m_terminal_state_no_login],
	};
	const [dot, text] = $derived(STATE[phase]);
	/** Ввод до `connected` не доходит: пункты, которые шлют его, закрыты. */
	const silent = $derived(phase !== 'connected');

	let searching = $state(false);
	let query = $state('');
	let missing = $state(false);
	let form = $state<HTMLFormElement | null>(null);

	async function toggleSearch() {
		searching = !searching;
		await tick();
		form?.querySelector('input')?.focus();
	}

	function find(e: SubmitEvent) {
		e.preventDefault();
		missing = query !== '' && !onfind(query);
	}
</script>

<div class="bar">
	<span class="state" role="status">
		<StatusDot variant={dot} pulse={phase === 'connecting'} />
		<span class="text">{text()}</span>
	</span>

	{#if !narrow}
		{#if searching}
			<form class="search" onsubmit={find} bind:this={form}>
				{#if missing}<span class="missing" role="status">{m.m_terminal_search_none()}</span>{/if}
				<Input
					type="search"
					bind:value={query}
					ariaLabel={m.m_terminal_search()}
					placeholder={m.m_terminal_search()}
					autocomplete="off"
					spellcheck={false}
					oninput={() => (missing = false)}
				/>
			</form>
		{/if}
		<IconButton
			ariaLabel={searching ? m.m_terminal_search_close() : m.m_terminal_search()}
			title={searching ? m.m_terminal_search_close() : m.m_terminal_search()}
			onclick={toggleSearch}
		>
			<Search aria-hidden="true" />
		</IconButton>
	{/if}
	<IconButton
		ariaLabel={m.m_terminal_font_smaller()}
		title={m.m_terminal_font_smaller()}
		disabled={fontSize <= FONT_MIN}
		onclick={() => onfont(fontSize - 1)}
	>
		<span aria-hidden="true">A−</span>
	</IconButton>
	<IconButton
		ariaLabel={m.m_terminal_font_larger()}
		title={m.m_terminal_font_larger()}
		disabled={fontSize >= FONT_MAX}
		onclick={() => onfont(fontSize + 1)}
	>
		<span aria-hidden="true">A+</span>
	</IconButton>
	{#if !narrow}
		<IconButton
			ariaLabel={full ? m.m_terminal_collapse() : m.m_terminal_expand()}
			title={full ? m.m_terminal_collapse() : m.m_terminal_expand()}
			onclick={onfull}
		>
			{#if full}<Minimize aria-hidden="true" />{:else}<Maximize aria-hidden="true" />{/if}
		</IconButton>
	{/if}
	<RowMenu ariaLabel={m.m_terminal_menu()}>
		{#snippet menu(close)}
			<RowMenuItem {close} onclick={onpaste} disabled={silent}>
				<span class="item">{m.m_terminal_paste()}{#if !narrow}<kbd>Ctrl+Shift+V</kbd>{/if}</span>
			</RowMenuItem>
			<RowMenuItem {close} onclick={() => onsecret('login')} disabled={silent}>{m.m_terminal_enter_login()}</RowMenuItem>
			<RowMenuItem {close} onclick={() => onsecret('password')} disabled={silent}>
				{m.m_terminal_enter_password()}
			</RowMenuItem>
			{#if hasSecrets}
				<RowMenuItem {close} onclick={onforget}>{m.m_terminal_forget()}</RowMenuItem>
			{/if}
			<RowMenuItem {close} onclick={onclear} divider>
				<span class="item">{m.m_terminal_clear()}{#if !narrow}<kbd>Ctrl+L</kbd>{/if}</span>
			</RowMenuItem>
			<RowMenuItem {close} onclick={onrestart}>{m.m_terminal_restart()}</RowMenuItem>
		{/snippet}
	</RowMenu>
</div>

<style>
	.bar {
		display: flex;
		align-items: center;
		gap: 4px;
		min-height: 36px;
		padding: 0 6px 0 12px;
		background: var(--color-bg-tertiary);
		border-bottom: 1px solid var(--color-border);
		font-size: 12px;
	}

	.state {
		display: flex;
		flex: 1;
		align-items: center;
		gap: 7px;
		min-width: 0;
	}

	.text {
		overflow: hidden;
		white-space: nowrap;
		text-overflow: ellipsis;
	}

	.search {
		display: flex;
		align-items: center;
		gap: 8px;
	}

	/* Поле ui выше полосы. */
	.search :global(.input-control) {
		height: 26px;
		font-size: 12px;
	}

	.missing {
		color: var(--color-text-muted);
		white-space: nowrap;
	}

	/* В макете точки меню стоят в строку. */
	.bar :global(.row-menu-btn svg) {
		transform: rotate(90deg);
	}

	.item {
		display: flex;
		align-items: baseline;
		justify-content: space-between;
		gap: 16px;
		white-space: nowrap;
	}

	kbd {
		font: inherit;
		font-size: 12px;
		color: var(--color-text-muted);
	}
</style>
