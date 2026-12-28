# Estado del proyecto

Fase actual: **0, base**. A falta de fusionar su pull request. Siguiente: fase 1.

## Funciona

Todo en QEMU y **sin probar en hardware real**.

- `cargo xtask test` compila, crea la imagen y la arranca desde un USB emulado. Sale con error si algo falla.
- **Cargador UEFI:** lee el kernel, comprueba que es válido, lo mapea con los permisos de cada sección, mapea la RAM y
  cede el control. Explica en pantalla por qué no puede arrancar.
- **Kernel:** valida lo que recibe, informa por el puerto serie y termina con código de éxito. Un `panic` termina con código
  de error.
- **Protección de memoria comprobada:** no se puede escribir en código ni en constantes, ni ejecutar datos, ni usar la
  dirección cero; la pila tiene página de guarda.
- **Imagen:** GPT y FAT32 generados por `xtask`, aceptados por `sgdisk`, `fsck.fat` y `mtools`.
- **Script de inventario:** 41 pruebas con datos simulados, y una ejecución real en Windows (máquina virtual, PowerShell
  5.1) en cada cambio. Batería, panel táctil y NVIDIA, solo con datos simulados.

## Límites conocidos

- Sin tablas de interrupciones: cualquier excepción de CPU reinicia la máquina (fase 1, tarea 1).
- **En un portátil no se vería nada del kernel**, solo los mensajes del cargador: aún no escribe en pantalla (tarea 2). La
  imagen de `cargo xtask image` no está pensada para grabarse todavía.
- Solo se usa un núcleo y no hay asignador de memoria.
- No hay sustitutos temporales (`STUB`).

## Siguiente paso

1. Que el usuario revise y fusione la pull request de la fase 0.
2. Que apruebe [las tareas de la fase 1](fase-1-tareas.md), para crear el milestone y las issues.
3. Empezar por la tarea 1: excepciones de CPU.

## Pendiente del usuario

- Ejecutar el [script de inventario](../tools/hwinfo/README.md) en los tres portátiles y devolver los JSON.

## Datos del entorno en la nube

- Cada sesión empieza sin QEMU: ejecutar `tools/setup-dev.sh`.
- No hay KVM, así que QEMU emula: sin PCID, INVPCID, x2APIC, TSC-deadline ni núcleos P/E. GitHub Actions sí tiene KVM.
- Las cifras de tiempo de la nube y de CI no sirven como rendimiento.
- PowerShell se descarga de `packages.microsoft.com` (paquete `powershell`).
