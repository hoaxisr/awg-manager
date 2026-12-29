<!-- «Чьи запросы обрабатывать»: сети роутера галками. -->
<script lang="ts">
	import { Card, Checkbox } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { SettingsDraft } from './settingsDraft.svelte';

	let { draft, disabled = false }: { draft: SettingsDraft; disabled?: boolean } = $props();

	const KEY = 'app.link';
	const chosen = $derived(draft.shown(KEY) as string[]);
	/** Сети роутера и то, что уже выбрано помимо них: снять можно всё. */
	const rows = $derived.by(() => {
		const lan = draft.interfaces.filter((i) => i.role === 'lan').map((i) => i.id);
		const saved = (draft.saved[KEY] ?? []) as string[];
		return [...new Set([...lan, ...saved, ...chosen])].map((id) => {
			const i = draft.interfaces.find((x) => x.id === id);
			return { id, title: i?.name ?? i?.ndmsName ?? id };
		});
	});
</script>

<Card>
	<h2 class="kv-title">{m.m_firc_set_lan()}</h2>
	<p class="kv-desc">
		{m.m_firc_set_lan_desc()}
		{#if draft.classes[KEY] === 'restart'}{m.m_firc_set_after_restart()}.{/if}
	</p>
	{#each rows as row (row.id)}
		<Checkbox
			label={row.title}
			checked={chosen.includes(row.id)}
			{disabled}
			onchange={(on) => draft.set(KEY, on ? [...chosen, row.id] : chosen.filter((id) => id !== row.id))}
		/>
	{/each}
	{#if draft.refused === KEY}<small class="bad" role="alert">{m.m_firc_set_refused()}</small>{/if}
</Card>

<style>
	.bad {
		font-size: 13px;
		color: var(--color-error);
	}
</style>
