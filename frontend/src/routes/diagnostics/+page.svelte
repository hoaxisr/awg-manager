<script lang="ts">
	import { Diagnostics } from '$lib/components/diagnostics';
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { m } from '$lib/i18n';
</script>

<PageContainer width="full">
	<PageHeader description={m.diag_desc()} />
	<Diagnostics />
</PageContainer>
