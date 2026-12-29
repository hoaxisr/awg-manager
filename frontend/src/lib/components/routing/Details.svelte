<!-- Ответ модуля дословно (или пояснение словами, `plain`) — под раскрытием. -->
<script lang="ts">
	import { m } from '$lib/i18n';

	let { text, plain = false }: { text?: string | null; plain?: boolean } = $props();
</script>

{#if text}
	<details>
		<summary>{m.failure_details()}</summary>
		{#if plain}<p>{text}</p>{:else}<code>{text}</code>{/if}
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

	p,
	code {
		display: block;
		margin: 4px 0 0;
		/* Плашка бывает и в прилипающей полосе: ответ длиннее экрана закрыл бы его весь. */
		max-height: 30vh;
		overflow: auto;
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}
</style>
