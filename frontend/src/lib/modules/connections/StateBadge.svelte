<script lang="ts">
	import { Badge } from '$lib/components/ui';

	let { state }: { state?: string } = $props();
</script>

<Badge variant={state === 'ESTABLISHED' ? 'success' : state === 'SYN_SENT' ? 'warning' : 'muted'}>{state ?? '—'}</Badge>
