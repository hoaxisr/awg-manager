/** Итог по одному правилу NDMS (routesmigrate.RuleResult). */
export interface RoutesMigrationRule {
	kind: 'dns' | 'static';
	name: string;
	groupName?: string;
	interfaces: string[];
	moved: boolean;
	/** Почему правило осталось в NDMS. */
	reason?: string;
	losses?: string[];
	/** С упавшими интерфейсами группа блокирует трафик, а не отпускает к провайдеру. */
	stricter?: boolean;
}

export interface RoutesMigrationReport {
	outcome: 'moved' | 'declined';
	at: string;
	rules: RoutesMigrationRule[];
}

/** GET /api/routes-migration. */
export interface RoutesMigrationState {
	pending: boolean;
	fircBlocked: boolean;
	rules: RoutesMigrationRule[];
	report: RoutesMigrationReport | null;
}
