<!-- Удаление политики: перечислено всё, что на неё ссылается. -->
<script lang="ts">
	import { ConfirmModal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import type { Policy, State } from './types';
	import { deviceTitle, engines, segmentNames } from './words';

	let { policy, state, busy, onconfirm, onclose }: { policy: Policy; state: State; busy: boolean; onconfirm: () => void; onclose: () => void } = $props();

	const devices = $derived(policy.devices.map((mac) => deviceTitle(state, mac)).join(', '));
	const segments = $derived(segmentNames(state, policy).join(', '));
	const rules = $derived(engines(state, policy.name));
</script>

<ConfirmModal open title={m.m_policies_delete_title({ name: policy.title })} message={m.m_policies_delete_text()} {busy} onConfirm={onconfirm} onClose={onclose}>
	{#if devices || segments || rules}
		<h4>{m.m_policies_delete_changes()}</h4>
		<ul>
			{#if devices}<li>{m.m_policies_delete_devices({ count: policy.devices.length, names: devices })}</li>{/if}
			{#if segments}<li>{m.m_policies_delete_segments({ names: segments })}</li>{/if}
			{#if rules}<li>{m.m_policies_delete_rules({ engines: rules })}</li>{/if}
		</ul>
	{/if}
	{#if policy.exits.length > 0}
		<h4>{m.m_policies_delete_stays()}</h4>
		<ul><li>{m.m_policies_delete_exits()}</li></ul>
	{/if}
</ConfirmModal>

<style>
	h4 {
		margin: 12px 0 6px;
		font-size: 14px;
		font-weight: 700;
	}

	ul {
		margin: 0;
		padding-left: 18px;
		list-style: disc;
		overflow-wrap: anywhere;
	}

	li {
		margin-bottom: 6px;
	}
</style>
