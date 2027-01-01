<!-- Файлы: кнопкой или перетаскиванием; выбранные названы, их можно убрать. -->
<script lang="ts">
	import Button from './Button.svelte';
	import DropZone from './DropZone.svelte';
	import FileLink from './FileLink.svelte';

	interface Props {
		label: string;
		accept: string;
		/** Имена выбранных. */
		names: string[];
		multiple?: boolean;
		disabled?: boolean;
		/** Подпись поверх области, пока файл над ней. */
		dropTitle: string;
		clearLabel: string;
		/** По одному вызову на файл. */
		onpick: (file: File) => void;
		onclear: () => void;
	}

	let { label, accept, names, multiple = false, disabled = false, dropTitle, clearLabel, onpick, onclear }: Props = $props();
</script>

<DropZone enabled={!disabled} title={dropTitle} ondropfile={onpick} guard>
	<div class="files">
		<FileLink {label} {accept} {multiple} variant="secondary" size="md" {disabled} {onpick} />
		{#if names.length > 0}
			<span>{names.join(', ')}</span>
			<Button variant="link" {disabled} onclick={onclear}>{clearLabel}</Button>
		{/if}
	</div>
</DropZone>

<style>
	.files {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px 14px;
		overflow-wrap: anywhere;
	}
</style>
