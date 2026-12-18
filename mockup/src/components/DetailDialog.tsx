import { useContext, type ComponentProps, type ReactElement, type ReactNode } from "react";
import { cn } from "@/lib/utils";
import { Dialog, DialogClose, DialogContent, DialogTitle, DialogTrigger } from "./ui/dialog";
import { Button } from "./ui/button";
import { OwnerContext, type OwnerButton } from "./Owner";

type Props = {
  trigger: ReactElement;
  title: ReactNode;
  children: ReactNode;
  className?: string;
  disabled?: boolean;
  open?: boolean;
  defaultOpen?: boolean;
  onOpenChange?: (open: boolean) => void;
};

export function DetailDialog({ trigger, title, children, className, disabled, open, defaultOpen, onOpenChange }: Props) {
  return (
    <Dialog open={open} defaultOpen={defaultOpen} onOpenChange={onOpenChange}>
      <DialogTrigger disabled={disabled} render={trigger} />
      <DialogContent className={cn("max-h-[90dvh] grid-rows-[auto_minmax(0,1fr)] sm:max-w-2xl", className)}>
        <DialogTitle className="max-h-[25dvh] overflow-auto pr-9 leading-snug [overflow-wrap:anywhere]">
          {title}
        </DialogTitle>
        <div className="min-w-0 overflow-auto overscroll-contain [overflow-wrap:anywhere]">{children}</div>
      </DialogContent>
    </Dialog>
  );
}

export function DetailOwnerButton({ action, children }: ComponentProps<typeof OwnerButton>) {
  const owner = useContext(OwnerContext);
  if (!owner) return null;
  return (
    <DialogClose render={<Button variant="outline" size="sm" />} onClick={() => owner.open(action)}>
      {children}
    </DialogClose>
  );
}
