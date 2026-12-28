<!-- FIRC работает отдельной службой: видно всё, изменить нельзя, пока не передан панели. -->
<script lang="ts">
	import { Button, ConfirmModal } from '$lib/components/ui';
	import Plate from '$lib/components/ui/Plate.svelte';
	import { m } from '$lib/i18n';

	interface Props {
		busy: boolean;
		onadopt: () => void;
	}

	let { busy, onadopt }: Props = $props();
	let asking = $state(false);
</script>

<Plate tone="info">
	<b>{m.m_firc_own_title()}</b>
	{m.m_firc_own_text()}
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
