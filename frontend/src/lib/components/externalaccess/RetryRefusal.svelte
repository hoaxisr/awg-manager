<!-- «Повторить» не дошло до ядра: отказ — в том разделе, где нажали, пока там есть что повторять. -->
<script lang="ts">
	import { SaveError } from '$lib/components/layout';
	import { m } from '$lib/i18n';
	import type { NameRetry, NameSection } from './nameRetry.svelte';

	interface Props {
		retry: NameRetry;
		section: NameSection;
		/** В разделе есть неработающее имя. */
		broken: boolean;
	}

	let { retry, section, broken }: Props = $props();
</script>

{#if broken && retry.from === section}
	<div><SaveError title={m.failure_not_done()} error={retry.error} /></div>
{/if}

<style>
	div {
		margin-top: 14px;
	}
</style>
