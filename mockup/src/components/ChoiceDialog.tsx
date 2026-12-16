import { Check, SlidersHorizontal } from "lucide-react";
import { Button } from "./ui/button";
import { Dialog, DialogTrigger, DialogClose, DialogContent, DialogTitle } from "./ui/dialog";

type Props<T extends string> = {
  title: string;
  value: T;
  choices: readonly (readonly [T, string])[];
  onChange: (choice: T) => void;
  className?: string;
};
export function ChoiceDialog<T extends string>({ title, value, choices, onChange, className }: Props<T>) {
  const name = choices.find(([id]) => id === value)?.[1] ?? title;
  return (
    <Dialog>
      <DialogTrigger
        render={
          <Button
            type="button"
            size="sm"
            variant="outline"
            className={"min-w-0 max-w-full " + (className ?? "")}
            aria-label={title + " · " + name}
          />
        }
      >
        <SlidersHorizontal />
        <span className="truncate">{name}</span>
      </DialogTrigger>
      <DialogContent className="max-h-[85dvh] grid-rows-[auto_minmax(0,1fr)] sm:max-w-md">
        <DialogTitle>{title}</DialogTitle>
        <div className="space-y-1 overflow-auto overscroll-contain">
          {choices.map(([id, text]) => (
            <DialogClose
              key={id}
              type="button"
              onClick={() => onChange(id)}
              className="flex min-h-11 w-full cursor-pointer items-center gap-2 rounded-md px-3 py-2 text-left text-sm hover:bg-muted aria-pressed:bg-muted"
              aria-pressed={id === value}
            >
              <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">{text}</span>
              {id === value && <Check className="size-4" />}
            </DialogClose>
          ))}
        </div>
      </DialogContent>
    </Dialog>
  );
}
