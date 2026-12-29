<!-- Ответ модуля дословно — под раскрытием. -->
<script lang="ts">
	import { m } from '$lib/i18n';

	let { text }: { text?: string | null } = $props();
</script>

{#if text}
	<details>
		<summary>{m.failure_details()}</summary>
		<code>{text}</code>
	</details>
{/if}

<style>
	details {
		margin-top: 4px;
		font-size: 13px;
		color: var(--color-text-secondary);
	}

	summary {
		width: fit-content;
		cursor: pointer;
	}

	code {
		display: block;
		margin-top: 4px;
		/* Плашка бывает и в прилипающей полосе: ответ длиннее экрана закрыл бы его весь. */
		max-height: 30vh;
		overflow: auto;
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}
</style>
