<!-- Закладка «Настройки»: куда отправлять, что делать с найденным и «Не предлагать». -->
<script lang="ts">
	import { LoadError } from '$lib/components/layout';
	import Notice from '$lib/components/routing/Notice.svelte';
	import { SaveBar } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { Draft } from '$lib/utils/draft.svelte';
	import { failureText } from '$lib/utils/failure';
	import Hidden from './Hidden.svelte';
	import type { AutolistPage, Fields } from './state.svelte';
	import Where from './Where.svelte';

	let { page, draft }: { page: AutolistPage; draft: Draft<Fields> } = $props();

	const form = $derived(draft.form!);

	const save = () =>
		draft.write(async () => {
			const sent = { ...form };
			const { mode } = draft.base!;
			await page.send(sent.target);
			// Правило уже записано: не примут остальное — менять осталось только его.
			draft.accept({ mode, target: sent.target });
			if (sent.mode === mode) return;
			await page.set({ mode: sent.mode });
			draft.accept(sent);
		});
</script>

<div class="grid">
	<div class="col">
		<Where way={page.way} target={form.target} mode={form.mode} limit={page.state.data?.limit ?? 0} disabled={draft.saving} ontarget={(key) => (form.target = key)} onmode={(mode) => (form.mode = mode)} />
	</div>
	{#if page.lists.data}
		<Hidden {page} sites={page.lists.data.hidden} />
	{:else if page.lists.error}
		<LoadError title={m.m_autolist_lists_failed()} error={page.lists.error} onretry={() => page.lists.reload()} />
	{/if}
</div>
<SaveBar dirty={draft.dirty} saving={draft.saving} onsave={() => void save()} oncancel={draft.discard}>
	{#if draft.refused}<Notice tone="error">{failureText(m.m_autolist_save_failed(), draft.refused)}</Notice>{/if}
</SaveBar>

<style>
	.grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(340px, 100%), 1fr));
		align-items: start;
		gap: 12px;
	}

	.col {
		display: grid;
		gap: 12px;
		min-width: 0;
	}
</style>
