<script lang="ts">
	import { Badge } from '$lib/components/ui';

	let { proto }: { proto: string } = $props();
</script>

<Badge variant={proto === 'tcp' ? 'info' : proto === 'udp' ? 'warning' : 'default'} uppercase>{proto}</Badge>
