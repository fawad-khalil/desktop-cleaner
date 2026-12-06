export type TabId = "disk" | "cleanup" | "duplicates" | "processes" | "caches" | "apps" | "startup" | "recommendations" | "health" | "hardware" | "drives" | "alerts";

/** Current sidebar tab, shared so any view can link to another. */
export const nav = $state<{ tab: TabId }>({ tab: "disk" });
