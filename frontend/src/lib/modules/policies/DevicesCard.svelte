<!-- Устройства политики и то, что ещё по ней ходит. -->
<script lang="ts">
	import CardRow from '$lib/components/routing/CardRow.svelte';
	import PageCard from '$lib/components/routing/PageCard.svelte';
	import { Button, StatusDot } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';
	import { failureText } from '$lib/utils/failure';
	import DevicePicker from './DevicePicker.svelte';
	import type { Writes } from './state.svelte';
	import type { Policy, State } from './types';
	import { deviceNote, segmentNames } from './words';

	let { policy, state: data, writes }: { policy: Policy; state: State; writes: Writes } = $props();

	let picking = $state(false);
	const rows = $derived(
		policy.devices.map((mac) => {
			const d = data.devices.find((x) => x.mac === mac);
			return { mac, title: d?.name || mac, note: d ? deviceNote(data, d) : m.m_policies_offline(), online: !!d?.online };
		}),
	);
	const segments = $derived(segmentNames(data, policy).join(', '));
</script>

<PageCard id="devices" title={m.m_policies_devices()} desc={m.m_policies_devices_desc()}>
	{#snippet actions()}
		{#if policy.standard}<Button size="md" onclick={() => (picking = true)}>{m.m_policies_add_devices()}</Button>{/if}
	{/snippet}
	{#if data.devicesReason}<Plate tone="warn">{failureText(m.m_policies_devices_unread(), new Error(data.devicesReason.message))}</Plate>{/if}
	{#each rows as d (d.mac)}
		<CardRow title={d.title} note={d.note} wrap>
			{#snippet lead()}<StatusDot variant={d.online ? 'success' : 'muted'} />{/snippet}
			{#if policy.standard}
				<Button variant="link" ariaLabel={m.m_policies_return_name({ name: d.title })} disabled={writes.request.busy} onclick={() => void writes.devices({ [d.mac]: null })}>
					{m.m_policies_return()}
				</Button>
			{/if}
		</CardRow>
	{:else}
		<p class="kv-muted">{m.m_policies_devices_empty()}</p>
	{/each}
	{#if segments}<p class="kv-desc">{m.m_policies_segments({ names: segments })}</p>{/if}
</PageCard>

{#if picking}
	<DevicePicker {policy} state={data} {writes} onclose={() => (picking = false)} />
{/if}
