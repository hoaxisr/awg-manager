<!-- Причина словами; ответ роутера дословно — под раскрытием. -->
<script lang="ts">
	import { m } from '$lib/i18n';

	interface Props {
		/** Пусто — раскрывать нечего. */
		reason: string;
		text?: string;
	}

	let { reason, text = m.m_freevpn_error_title() }: Props = $props();
</script>

{text}
{#if reason}
	<details>
		<summary>{m.failure_details()}</summary>
		{reason}
	</details>
{/if}

<style>
	details {
		margin-top: 2px;
		font-size: 12px;
		color: var(--color-text-secondary);
		overflow-wrap: anywhere;
	}
	summary {
		width: fit-content;
		cursor: pointer;
	}
</style>
