<!-- Сохранённое изменил кто-то другой, пока здесь правили: взять его или записать своё поверх. -->
<script lang="ts">
	import { Button, ConfirmModal } from '$lib/components/ui';
	import { m } from '$lib/i18n';
	import Notice from './Notice.svelte';

	interface Props {
		ontake: () => void;
		/** Согласие уже получено. */
		onforce: () => void;
	}

	let { ontake, onforce }: Props = $props();

	let confirming = $state(false);
</script>

<Notice tone="warn">
	{m.edit_conflict()}
	{#snippet actions()}
		<Button size="md" onclick={ontake}>{m.edit_conflict_take()}</Button>
		<Button size="md" onclick={() => (confirming = true)}>{m.edit_conflict_force()}</Button>
	{/snippet}
</Notice>

<ConfirmModal
	open={confirming}
	title={m.edit_conflict_confirm_title()}
	message={m.edit_conflict_confirm_text()}
	confirmLabel={m.edit_conflict_force()}
	onConfirm={() => {
		confirming = false;
		onforce();
	}}
	onClose={() => (confirming = false)}
/>
