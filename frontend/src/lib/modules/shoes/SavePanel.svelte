<script lang="ts">
	// Низ страницы: отказ сохранения, чужая правка и полоса «Сохранить / Отмена».
	import { ApiError } from '$lib/api/core';
	import { m } from '$lib/i18n';
	import { Button, ConfirmModal, SaveBar } from '$lib/components/ui';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { errorText } from './errors';
	import type { ShoesPage } from './state.svelte';

	interface Props {
		page: ShoesPage;
		/** Где отказ: «Правило 2», «Список «Реклама»»; пусто — места нет. */
		place: string;
		/** Что не даст сохранить, с местом: модуль отказал бы. */
		problem?: string;
	}

	let { page, place, problem = '' }: Props = $props();

	let confirming = $state(false);
	const reason = $derived(page.saveError ? errorText(page.saveError, 'save') : '');
</script>

<SaveBar
	dirty={page.dirty}
	saving={page.saving}
	disabled={page.conflict || problem !== ''}
	note={page.state?.right.held ? m.m_shoes_save_note() : ''}
	onsave={() => page.save()}
	oncancel={() => page.cancel()}
>
	{#if problem && !page.conflict}
		<Notice tone="warn">{problem}</Notice>
	{/if}

	{#if reason}
		<Notice tone="error" details={page.saveError instanceof ApiError ? page.saveError.message : null}>
			{place ? m.m_shoes_save_at({ place, reason }) : reason}
		</Notice>
	{/if}

	{#if page.conflict}
		<Notice tone="warn">
			{m.m_shoes_conflict()}
			{#snippet actions()}
				<Button size="md" onclick={() => page.cancel()}>{m.m_shoes_conflict_take()}</Button>
				<Button size="md" onclick={() => (confirming = true)}>{m.m_shoes_conflict_force()}</Button>
			{/snippet}
		</Notice>
	{/if}
</SaveBar>

<ConfirmModal
	open={confirming}
	title={m.m_shoes_conflict_confirm_title()}
	message={m.m_shoes_conflict_confirm_text()}
	confirmLabel={m.m_shoes_conflict_force()}
	onConfirm={() => {
		confirming = false;
		void page.save(true);
	}}
	onClose={() => (confirming = false)}
/>
