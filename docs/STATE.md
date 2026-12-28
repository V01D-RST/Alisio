# Estado del proyecto

Fase actual: **0, base**. Pendiente de que se apruebe [la propuesta](propuesta-fase-0.md).

## Funciona

- `tools/hwinfo/Get-HardwareInventory.ps1`: 41 pruebas pasan con datos simulados (PowerShell 7 en Linux).
  **Sin probar en Windows ni en los portátiles.**

## No existe todavía

- Cargador, kernel, `xtask` e integración continua. No se empiezan sin aprobar la propuesta.

## Siguiente paso

1. Recibir la aprobación de D1 a D5, la estructura, el orden de fases, la regla de dependencias indirectas y
   el nombre.
2. Convertir cada decisión en un ADR y actualizar `SPEC.md` solo con los cambios aprobados.
3. Crear la estructura, la integración continua, el cargador mínimo y el kernel que saluda por el puerto
   serie. Abrir la pull request y proponer las issues de la fase 1.

## Pendiente del usuario

- Ejecutar el script de inventario en los tres portátiles y devolver los JSON.

## Datos del entorno en la nube

- Sin KVM. QEMU 8.2.2 (TCG) no emula PCID, INVPCID, x2APIC, TSC-deadline ni núcleos P/E.
- Cada sesión empieza sin QEMU. Se instala con:
  `apt-get update && apt-get install -y --no-install-recommends qemu-system-x86 ovmf mtools`
  y `rustup target add x86_64-unknown-uefi x86_64-unknown-none`.
- PowerShell se descarga de `packages.microsoft.com` (paquete `powershell`); GitHub Releases y PowerShell
  Gallery están bloqueados.
