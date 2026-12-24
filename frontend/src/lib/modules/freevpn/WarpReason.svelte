<!-- Почему подключение не поднялось: словами; ответ роутера дословно — под раскрытием. -->
<script lang="ts">
	import { m } from '$lib/i18n';

	interface Props {
		reason: string;
	}

	let { reason }: Props = $props();
</script>

{m.m_freevpn_error_title()}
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
