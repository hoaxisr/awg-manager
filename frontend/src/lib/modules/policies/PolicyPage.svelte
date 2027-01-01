<!-- Одна политика: `/policies/<имя>`. Монтируется заново на каждое имя (`{#key}` у маршрута). -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { LoadError, PageContainer } from '$lib/components/layout';
	import PageTop from '$lib/components/routing/PageTop.svelte';
	import { Button } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import BasicsCard from './BasicsCard.svelte';
	import DeleteModal from './DeleteModal.svelte';
	import DevicesCard from './DevicesCard.svelte';
	import ExitsCard from './ExitsCard.svelte';
	import FailedDevices from './FailedDevices.svelte';
	import ModuleDownNotice from './ModuleDownNotice.svelte';
	import { PoliciesStore, Writes } from './state.svelte';
	import { count } from './words';
	import WriteProblem from './WriteProblem.svelte';

	let { name }: { name: string } = $props();

	const store = new PoliciesStore();
	// svelte-ignore state_referenced_locally
	const writes = new Writes(store, name);
	onMount(() => store.start());

	const data = $derived(store.read.data);
	const policy = $derived(data?.policies.find((p) => p.name === name));
	let deleting = $state(false);

	async function remove() {
		const ok = await writes.remove(policy!);
		deleting = false;
		if (!ok) return;
		// Удалённой политике черновик не нужен: вопрос о нём не задаём.
		writes.draft = null;
		await goto('/policies');
	}

	const description = $derived.by(() => {
		if (!policy) return undefined;
		return policy.standard ? `${policy.name} · ${count(policy.devices.length)}` : m.m_policies_foreign_page();
	});
</script>

<PageContainer width="full">
	<PageTop back={{ href: '/policies', label: m.m_policies_back() }} title={policy?.title ?? name} {description}>
		{#snippet actions()}
			{#if policy?.standard}
				<span class="delete"><Button variant="link" onclick={() => (deleting = true)}>{m.m_policies_delete()}</Button></span>
			{/if}
		{/snippet}
	</PageTop>
	{#if store.read.error}
		<LoadError title={m.m_policies_load_failed()} error={store.read.error} onretry={() => store.read.reload()} />
	{/if}
	{#if data && !policy}
		<Plate>{m.m_policies_not_found()}</Plate>
	{:else if data && policy}
		<div class="cards">
			<WriteProblem {writes} />
			<FailedDevices failed={writes.failed} state={data} />
			<ModuleDownNotice {policy} state={data} />
			{#if policy.standard}<BasicsCard {policy} {writes} />{/if}
			<ExitsCard {policy} state={data} {writes} />
			<DevicesCard {policy} state={data} {writes} />
		</div>
		{#if deleting}
			<DeleteModal {policy} state={data} busy={writes.request.busy} onconfirm={remove} onclose={() => (deleting = false)} />
		{/if}
	{/if}
</PageContainer>

<style>
	.cards {
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		gap: 12px;
	}

	.delete :global(.kv-link) {
		color: var(--color-error);
	}
</style>
