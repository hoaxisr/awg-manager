<!-- Списков отмечено больше, чем берёт группа. -->
<script lang="ts">
	import Notice from '$lib/components/routing/Notice.svelte';
	import { m } from '$lib/i18n';
	import { MAX_LISTS } from './groupProblems';

	let { count }: { count: number } = $props();
</script>

<Notice tone="warn">{m.m_firc_lists_excess({ max: MAX_LISTS, count })}</Notice>
