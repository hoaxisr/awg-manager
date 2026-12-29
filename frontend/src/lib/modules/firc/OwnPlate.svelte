<!-- FIRC работает отдельной службой: видно всё, изменить нельзя, пока не передан панели. -->
<script lang="ts">
	import { Button, ConfirmModal } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';

	interface Props {
		busy: boolean;
		stopped?: boolean;
		onadopt: () => void;
	}

	let { busy, stopped = false, onadopt }: Props = $props();
	let asking = $state(false);
</script>

<Plate tone="info">
	{#if stopped}
		<b>{m.m_firc_stopped_title()}</b>
		{m.m_firc_stopped_text()} <code>/opt/etc/init.d/S99firc start</code>
	{:else}
		<b>{m.m_firc_own_title()}</b>
		{m.m_firc_own_text()}
	{/if}
	<div class="kv-links">
		<Button variant="link" disabled={busy} onclick={() => (asking = true)}>{m.m_firc_adopt()}</Button>
	</div>
</Plate>

<ConfirmModal
	open={asking}
	title={m.m_firc_adopt_title()}
	message={m.m_firc_adopt_text()}
	confirmLabel={m.m_firc_adopt()}
	variant="primary"
	onConfirm={() => {
		asking = false;
		onadopt();
	}}
	onClose={() => (asking = false)}
/>
