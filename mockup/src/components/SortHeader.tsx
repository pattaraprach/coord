import { ArrowDown, ArrowUp, ArrowUpDown } from "lucide-react";
import type { ColumnDef } from "@tanstack/react-table";
import type { DataGridFeatures } from "@/components/reui/data-grid/data-grid";
import { Button } from "@/components/ui/button";

export function sortable<T extends object>(label: string): ColumnDef<DataGridFeatures, T>["header"] {
  return ({ column }) => {
    const direction = column.getIsSorted();
    const Icon = direction === "asc" ? ArrowUp : direction === "desc" ? ArrowDown : ArrowUpDown;
    return (
      <Button
        size="sm"
        variant="ghost"
        className="-ml-2"
        aria-label={label + (direction ? ", sorted " + (direction === "asc" ? "ascending" : "descending") : "")}
        onClick={() => column.toggleSorting(direction === "asc")}
      >
        {label}
        <Icon className="size-3 text-muted-foreground" aria-hidden />
      </Button>
    );
  };
}
