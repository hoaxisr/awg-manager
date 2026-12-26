<script lang="ts">
	import { Badge } from '$lib/components/ui';

	let { label = '', state = 'off' }: { label?: string; state?: 'ok' | 'off' | 'warn' | 'err' } = $props();
</script>

<Badge {state}>{label}</Badge>
