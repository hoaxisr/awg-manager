<!-- В Keenetic изменили то, что ведёт панель: что именно и два ответа — взять оттуда или вернуть своё. -->
<script lang="ts">
	import Button from './Button.svelte';
	import Plate from './Plate.svelte';

	interface Action {
		label: string;
		run: () => Promise<unknown>;
	}

	interface Props {
		text: string;
		/** Отказ на последнее действие. */
		failed?: string;
		busy: boolean;
		take: Action;
		restore: Action;
	}

	let { text, failed, busy, take, restore }: Props = $props();
</script>

<Plate tone="warn">
	<p>{text}</p>
	{#if failed}<p role="alert">{failed}</p>{/if}
	<div class="links">
		<Button variant="link" disabled={busy} onclick={() => void take.run()}>{take.label}</Button>
		<Button variant="link" disabled={busy} onclick={() => void restore.run()}>{restore.label}</Button>
	</div>
</Plate>

<style>
	p {
		margin: 0 0 4px;
	}

	.links {
		display: flex;
		flex-wrap: wrap;
		gap: 4px 18px;
	}
</style>
