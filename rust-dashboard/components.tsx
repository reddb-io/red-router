import {
  cloneElement,
  useLayoutEffect,
  useMemo,
  useRef,
  type ComponentPropsWithRef,
  type ComponentPropsWithoutRef,
  type ReactElement,
  type ReactNode,
} from "react";
import { mergeProps } from "@base-ui/react/merge-props";
import * as Kit from "@reddb-io/design-system/base";
import {
  button,
  card,
  checkbox,
  dialog,
  dialogClose,
  disclosure,
  fieldset,
  fileInput,
  radioGroup,
  sectionHeading,
  table,
  tabs,
  type DialogSize,
  type Tone,
} from "@reddb-io/design-system/base/recipes";
import { pageHeading } from "@reddb-io/design-system/app/recipes";
import { Icon, type IconName } from "./Icon";

const actionVariants = {
  primary: { variant: "primary" },
  accent: { variant: "primary" },
  secondary: { variant: "secondary" },
  outline: { variant: "secondary" },
  ghost: { variant: "ghost" },
  warning: { variant: "primary", tone: "warning" },
  danger: { variant: "secondary", tone: "danger" },
  success: { variant: "primary", tone: "success" },
} as const;

type NativeButton = ComponentPropsWithRef<"button">;
interface ButtonProps extends NativeButton {
  variant?: keyof typeof actionVariants;
  size?: "sm" | "md" | "lg";
  loading?: boolean;
  fullWidth?: boolean;
  icon?: IconName;
  iconRight?: IconName;
}

export function Button({
  variant = "primary",
  size = "md",
  loading = false,
  fullWidth = false,
  icon,
  iconRight,
  disabled,
  className,
  children,
  ...props
}: ButtonProps) {
  return (
    <Kit.Button
      {...actionVariants[variant]}
      size={size}
      block={fullWidth}
      loading={loading}
      disabled={disabled}
      className={className}
      {...props}
    >
      {!loading && icon ? <Icon name={icon} /> : null}
      {children}
      {!loading && iconRight ? <Icon name={iconRight} /> : null}
    </Kit.Button>
  );
}

interface CardProps extends Omit<ComponentPropsWithoutRef<"div">, "title"> {
  title?: ReactNode;
  subtitle?: ReactNode;
  icon?: IconName;
  action?: ReactNode;
  padding?: "none" | "xs" | "sm" | "md" | "lg";
  hover?: boolean;
  elev?: boolean;
}

export function Card({
  title,
  subtitle,
  icon,
  action,
  padding = "md",
  hover = false,
  elev = false,
  className,
  children,
  ...props
}: CardProps) {
  const slots = card();
  const header =
    title || action ? (
      <div className={slots.headerRow()}>
        <div className={slots.titleRow()}>
          {icon ? <Icon name={icon} /> : null}
          <div className={slots.headerMeta()}>
            {title ? <h3 className={slots.title()}>{title}</h3> : null}
            {subtitle ? <p className={slots.description()}>{subtitle}</p> : null}
          </div>
        </div>
        {action}
      </div>
    ) : undefined;
  return (
    <Kit.Card
      {...props}
      raised={elev}
      padding={padding === "xs" ? "sm" : padding === "lg" ? "md" : padding}
      header={header}
      className={[hover && "hover:border-ink-muted", className].filter(Boolean).join(" ")}
    >
      {children}
    </Kit.Card>
  );
}

const surface = card();
type SurfaceTag = "div" | "section" | "article";

export function Surface({
  as: Element = "div",
  className,
  ...props
}: ComponentPropsWithoutRef<"section"> & { as?: SurfaceTag }) {
  return <Element className={surface.root({ class: ["block min-w-0", className] })} {...props} />;
}

interface DialogProps extends ComponentPropsWithoutRef<"dialog"> {
  size?: DialogSize;
  onDismiss: () => void;
  dismissible?: boolean;
  busy?: boolean;
}

export function Dialog({
  className,
  size,
  onDismiss,
  dismissible = false,
  busy = false,
  ...props
}: DialogProps) {
  const element = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const modal = element.current;
    modal?.showModal();
    return () => modal?.close();
  }, []);
  return (
    <dialog
      ref={element}
      aria-modal="true"
      tabIndex={-1}
      className={dialog({
        size,
        class: ["max-h-[90dvh] w-[calc(100%-2rem)] overflow-y-auto", className],
      })}
      onCancel={(event) => {
        event.preventDefault();
        if (!busy) onDismiss();
      }}
      onClick={(event) => {
        if (!dismissible || busy || event.target !== event.currentTarget) return;
        const box = event.currentTarget.getBoundingClientRect();
        if (
          event.clientX < box.left ||
          event.clientX > box.right ||
          event.clientY < box.top ||
          event.clientY > box.bottom
        ) {
          onDismiss();
        }
      }}
      {...props}
    />
  );
}

export function DialogClose({ className, ...props }: ButtonProps) {
  return (
    <Button variant="ghost" size="sm" className={dialogClose({ class: className })} {...props} />
  );
}

const upload = fileInput();
const radio = radioGroup();

const check = checkbox();

export function TextInput({ className, type, size, ...props }: ComponentPropsWithRef<"input">) {
  // These choices already have a product label. Use the DS choice slots to
  // keep the input inside that label without nesting a second Field.
  if (type === "checkbox" || type === "radio") {
    const isRadio = type === "radio";
    const choice = isRadio ? radio : check;
    return (
      <span data-choice-control className={isRadio ? radio.choice() : check.root()}>
        <input
          {...props}
          size={size}
          type={type}
          className={choice.control({ class: className })}
        />
        <span aria-hidden="true" data-choice-box className={choice.box()} />
        <span aria-hidden="true" className={isRadio ? radio.dot() : check.mark()} />
      </span>
    );
  }
  if (type === "file" || type === "hidden") {
    return (
      <input
        {...props}
        size={size}
        type={type}
        className={type === "file" ? upload.control({ class: className }) : className}
      />
    );
  }
  return <Kit.Input type={type} htmlSize={size} className={className} {...props} />;
}

export function SelectField({ size, ...props }: ComponentPropsWithRef<"select">) {
  return <Kit.Select htmlSize={size} {...props} />;
}

export const TextArea = Kit.Textarea;
export const FieldLabel = Kit.Label;

const group = fieldset();

export function FieldGroup({ className, ...props }: ComponentPropsWithoutRef<"fieldset">) {
  return <fieldset className={group.root({ class: className })} {...props} />;
}

export function FieldLegend({ className, ...props }: ComponentPropsWithoutRef<"legend">) {
  return <legend className={group.legend({ class: className })} {...props} />;
}

export const Link = Kit.Link;
export const Divider = Kit.Divider;

export function Tooltip({
  content,
  children,
}: {
  content: string;
  children: ReactElement<NativeButton>;
}) {
  return (
    <Kit.Tooltip
      content={content}
      child={({ props }) => {
        // Keep the user's click action alongside the tooltip's dismissal handler.
        return cloneElement(children, mergeProps<"button">(props, children.props));
      }}
    />
  );
}

const heading = pageHeading();
const section = sectionHeading();

export function PageTitle({ className, ...props }: ComponentPropsWithoutRef<"h1">) {
  return <h1 className={heading.title({ class: className })} {...props} />;
}

export function SectionTitle({
  as: Element = "h2",
  className,
  ...props
}: ComponentPropsWithoutRef<"h2"> & { as?: "h2" | "h3" | "h4" }) {
  return <Element className={section.title({ class: className })} {...props} />;
}

export function Badge({
  className,
  variant,
  ...props
}: ComponentPropsWithoutRef<"span"> & {
  children: ReactNode;
  variant?: "neutral" | "primary" | "outline";
}) {
  return (
    <Kit.Badge
      variant={variant === "outline" ? "outline" : variant === "primary" ? "filled" : "tinted"}
      className={className}
      {...props}
    />
  );
}

const tableStyle = table();

export function DataTable({ className, ...props }: ComponentPropsWithRef<"table">) {
  const name = props["aria-label"];
  const labelledBy = props["aria-labelledby"];
  return (
    <div
      data-table-scroll
      role={name || labelledBy ? "region" : undefined}
      aria-label={name}
      aria-labelledby={labelledBy}
      tabIndex={0}
      className={tableStyle.root()}
    >
      <table data-table className={tableStyle.table({ class: className })} {...props} />
    </div>
  );
}

export function TableHeader({ className, ...props }: ComponentPropsWithoutRef<"thead">) {
  return <thead className={tableStyle.header({ class: className })} {...props} />;
}

export function TableRow({ className, ...props }: ComponentPropsWithoutRef<"tr">) {
  return <tr className={tableStyle.row({ class: className })} {...props} />;
}

export function TableHeading({ className, ...props }: ComponentPropsWithoutRef<"th">) {
  return <th scope="col" className={tableStyle.head({ class: className })} {...props} />;
}

export function TableCell({ className, ...props }: ComponentPropsWithoutRef<"td">) {
  return <td className={tableStyle.cell({ class: className })} {...props} />;
}

export function TableCaption({ className, ...props }: ComponentPropsWithoutRef<"caption">) {
  return <caption className={tableStyle.caption({ class: className })} {...props} />;
}

const fold = disclosure();

export function Disclosure({ className, children, ...props }: ComponentPropsWithRef<"details">) {
  return (
    <details
      data-disclosure
      className={fold.root({ class: ["group/disclosure", className] })}
      {...props}
    >
      {children}
    </details>
  );
}

export function DisclosureSummary({
  className,
  children,
  ...props
}: ComponentPropsWithoutRef<"summary">) {
  return (
    <summary
      className={button({
        variant: "secondary",
        size: "sm",
        class: fold.trigger({ class: className }),
      })}
      {...props}
    >
      {children}
      <span
        aria-hidden="true"
        className={fold.indicator({ class: "group-open/disclosure:rotate-180" })}
      >
        ⌄
      </span>
    </summary>
  );
}

export function DisclosureContent({ className, ...props }: ComponentPropsWithoutRef<"div">) {
  return <div className={fold.content({ class: className })} {...props} />;
}

export function Feedback({
  tone = "danger",
  as: _as,
  role: _role,
  ...props
}: ComponentPropsWithoutRef<"div"> & { tone?: Tone; as?: "div" | "p" }) {
  return <Kit.Alert tone={tone} {...props} />;
}

export function LoadingStatus({ children, className }: { children: string; className?: string }) {
  return <Kit.LoadingIndicator label={children} className={className} />;
}

export function StatusIndicator({
  state,
  className,
  children,
}: {
  state: Tone;
  className?: string;
  children: string;
}) {
  return <Kit.StatusIndicator tone={state} label={children} className={className} />;
}

export function EmptyState({ children }: { children: string }) {
  return <Kit.EmptyState size="sm" title={children} />;
}

export const Progress = Kit.Progress;
export const Meter = Kit.Meter;

/** The Kit keeps panel shells mounted for aria-controls. Only mount the active
 * workspace's children so inactive panels cannot start requests or retain inputs. */
export function Tabs<T extends string>({
  label,
  items,
  value,
  onValueChange,
  disabled,
  children,
}: {
  label: string;
  items: readonly { id: T; label: string; disabled?: boolean }[];
  value: T;
  onValueChange: (value: T) => void;
  disabled?: boolean;
  children: ReactNode;
}) {
  const options = useMemo(
    () => items.map(({ id, label, disabled }) => ({ value: id, label, disabled })),
    [items]
  );
  return (
    <Kit.Tabs
      label={label}
      items={options}
      value={value}
      disabled={disabled}
      contentClass="space-y-6"
      onValueChange={(next) => {
        const item = items.find(({ id }) => id === next);
        if (item && !item.disabled && !disabled) onValueChange(item.id);
      }}
    >
      {(item) => (item.value === value ? children : null)}
    </Kit.Tabs>
  );
}

// Files and Batches are distinct URLs. Keep native link navigation (including
// opening a new tab), with the same visual recipe as the managed tabs above.
const tab = tabs();

export function TabList({
  as: Element,
  className,
  ...props
}: ComponentPropsWithoutRef<"nav"> & { as: "nav" }) {
  return <Element className={tab.list({ class: className })} {...props} />;
}

function tabActionClass(className?: string) {
  return button({ variant: "ghost", size: "sm", class: tab.trigger({ class: className }) });
}

export function TabLink({ className, ...props }: ComponentPropsWithoutRef<"a">) {
  return (
    <a
      className={tabActionClass(className)}
      data-state={props["aria-current"] === "page" ? "active" : "inactive"}
      {...props}
    />
  );
}
