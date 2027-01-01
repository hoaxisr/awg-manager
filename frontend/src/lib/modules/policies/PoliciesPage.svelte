<!-- Список политик: `/policies`. -->
<script lang="ts">
	import { onMount } from 'svelte';
	import { EmptyState, LoadError, PageContainer, PageHeader } from '$lib/components/layout';
	import { Button } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import CreateDrawer from './CreateDrawer.svelte';
	import DeleteModal from './DeleteModal.svelte';
	import PolicyTable from './PolicyTable.svelte';
	import { PoliciesStore, Writes } from './state.svelte';
	import type { Policy } from './types';
	import WriteProblem from './WriteProblem.svelte';

	const store = new PoliciesStore();
	const writes = new Writes(store);
	onMount(() => store.start());

	const data = $derived(store.read.data);
	let creating = $state(false);
	/** Имя удаляемой: саму политику берём свежей. */
	let deleting = $state('');
	const doomed = $derived(data?.policies.find((p) => p.name === deleting));

	async function remove(policy: Policy) {
		await writes.remove(policy);
		deleting = '';
	}
</script>

<PageContainer width="full">
	<PageHeader description={m.m_policies_desc()} />
	{#if store.read.error}
		<LoadError title={m.m_policies_load_failed()} error={store.read.error} onretry={() => store.read.reload()} />
	{/if}
	<WriteProblem {writes} />
	{#if data?.policies.length === 0}
		<EmptyState title={m.m_policies_empty()} description={m.m_policies_empty_hint()}>
			{#snippet action()}
				<Button variant="primary" size="md" onclick={() => (creating = true)}>{m.m_policies_create()}</Button>
			{/snippet}
		</EmptyState>
	{:else if data}
		<div class="bar">
			<p class="kv-desc">
				{m.m_policies_summary({ total: data.policies.length, devices: data.policies.reduce((n, p) => n + p.devices.length, 0) })}
				<Button variant="link" onclick={() => store.read.reload()}>{m.m_policies_refresh()}</Button>
			</p>
			<Button variant="primary" size="md" onclick={() => (creating = true)}>{m.m_policies_create()}</Button>
		</div>
		<PolicyTable state={data} ondelete={(p) => (deleting = p.name)} />
		{#if doomed}
			<DeleteModal policy={doomed} state={data} busy={writes.request.busy} onconfirm={() => void remove(doomed)} onclose={() => (deleting = '')} />
		{/if}
	{/if}
	{#if creating}
		<CreateDrawer onclose={() => (creating = false)} />
	{/if}
</PageContainer>

<style>
	.bar {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
	}

	.bar p {
		margin: 0;
	}
</style>
