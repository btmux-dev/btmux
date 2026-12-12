import { useEffect, useId, useRef, useState } from 'react';
import { Dialog, DialogHeader } from '@astryxdesign/core/Dialog';
import { HStack, Layout, LayoutContent, LayoutFooter, VStack } from '@astryxdesign/core/Layout';
import { Button } from '@astryxdesign/core/Button';
import { Switch } from '@astryxdesign/core/Switch';
import { Text } from '@astryxdesign/core/Text';
import { KeyHint } from './KeyHint';
import { dialogSize } from '../lib/dialogSize';
import { layerTakesEscape } from '../lib/layerEscape';
import type { ConfirmSpec } from '../lib/agentKeys';

/**
 * The Agents view's confirmation: `y` confirms, `n` and `esc` refuse, and
 * focus starts on refusing, so Enter is safe. `option` adds a switch, whose
 * value `onConfirm` gets.
 */
export function ConfirmDialog({
  spec,
  onConfirm,
  onClose,
}: {
  /** Open while set. */
  spec: Omit<ConfirmSpec, 'subject'> | null;
  onConfirm: (option: boolean) => void;
  onClose: () => void;
}) {
  const [on, setOn] = useState(false);
  const refuse = useRef<HTMLButtonElement>(null);
  const descriptionId = useId();
  const isOpen = spec !== null;
  const title = spec?.title;
  useEffect(() => {
    if (!isOpen) return;
    setOn(false);
    // After the dialog takes focus itself.
    const id = requestAnimationFrame(() => refuse.current?.focus());
    return () => cancelAnimationFrame(id);
  }, [isOpen, title]);
  return (
    <Dialog
      isOpen={isOpen}
      onOpenChange={(value) => {
        if (!value) onClose();
      }}
      role="alertdialog"
      aria-describedby={descriptionId}
      {...dialogSize('S')}
      onKeyDown={(e: React.KeyboardEvent) => {
        if (layerTakesEscape(e)) return;
        // React bubbles portal events to the Agents view's handler.
        e.stopPropagation();
        if (e.metaKey || e.ctrlKey || e.altKey) return;
        if (e.key === 'Escape' || e.key === 'n') {
          e.preventDefault();
          onClose();
        } else if (e.key === 'y') {
          e.preventDefault();
          onConfirm(on);
        }
      }}
      data-agent-confirm
    >
      <Layout
        header={<DialogHeader title={spec?.title ?? ''} onOpenChange={(value) => !value && onClose()} />}
        content={
          <LayoutContent padding={4}>
            <VStack gap={3} data-epic-confirm>
              <Text id={descriptionId}>{spec?.description}</Text>
              {spec?.option && (
                <Switch
                  label={spec.option.label}
                  labelTooltip={spec.option.tip}
                  size="sm"
                  value={on}
                  onChange={setOn}
                />
              )}
            </VStack>
          </LayoutContent>
        }
        footer={
          <LayoutFooter hasDivider>
            <HStack gap={2} hAlign="end" vAlign="center">
              <HStack gap={3} vAlign="center" className="mr-auto">
                <KeyHint keys={['y']} label="confirm" />
                <KeyHint keys={['n']} label="back" />
              </HStack>
              <Button ref={refuse} label="Back" variant="secondary" onClick={onClose} />
              <Button
                label={spec?.actionLabel ?? ''}
                variant={spec?.actionVariant ?? 'destructive'}
                onClick={() => onConfirm(on)}
              />
            </HStack>
          </LayoutFooter>
        }
      />
    </Dialog>
  );
}
