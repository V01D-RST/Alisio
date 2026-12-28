# Estado del proyecto

Fase actual: **1, kernel**. La fase 0 está cerrada y fusionada.

| Tarea | Estado |
|---|---|
| 1. Excepciones de CPU | Hecha, a falta de fusionar |
| 2 a 17 | Sin empezar, ver [la lista](fase-1-tareas.md) |

## Funciona

Todo en QEMU y **sin probar en hardware real**.

- `cargo xtask test` compila, crea la imagen y la arranca desde un USB emulado. Sale con error si algo falla.
- **Cargador UEFI:** lee el kernel, comprueba que es válido, lo mapea con los permisos de cada sección, mapea la RAM y
  cede el control. Explica en pantalla por qué no puede arrancar.
- **Kernel:** valida lo que recibe, informa por el puerto serie y termina con código de éxito. Un `panic` termina con código
  de error.
- **Informe de fallos:** cualquier excepción de CPU termina con la causa, la dirección y los registros, en vez de reiniciar.
  Funciona también con la pila agotada o inservible, porque los fallos más graves usan pilas de emergencia propias.
- **Protección de memoria comprobada:** no se puede escribir en código ni en constantes, ni ejecutar datos, ni usar la
  dirección cero; la pila tiene página de guarda.
- **Imagen:** GPT y FAT32 generados por `xtask`, aceptados por `sgdisk`, `fsck.fat` y `mtools`.
- **Script de inventario:** 41 pruebas con datos simulados, y una ejecución real en Windows (máquina virtual, PowerShell
  5.1) en cada cambio. Batería, panel táctil y NVIDIA, solo con datos simulados.

## Límites conocidos

- Toda excepción detiene el sistema, también una NMI. Las interrupciones de dispositivos siguen apagadas (tarea 8).
- El aviso de error de hardware (*machine check*) tiene su informe, probado con una interrupción simulada. El kernel aún
  no comprueba que el firmware lo haya activado en la CPU; sin activar, un error así reiniciaría el equipo (tarea 7).
- Las tres pilas de emergencia comparten una sola página de guarda, hasta que el kernel gestione su memoria (tarea 5).
- **En un portátil no se vería nada del kernel**, solo los mensajes del cargador: aún no escribe en pantalla (tarea 2). La
  imagen de `cargo xtask image` no está pensada para grabarse todavía.
- Solo se usa un núcleo y no hay asignador de memoria.
- No hay sustitutos temporales (`STUB`).

## Siguiente paso

1. Que el usuario revise y fusione la pull request de la tarea 1.
2. Tarea 2: texto en pantalla y pantalla de error.

## Pendiente del usuario

- Ejecutar el [script de inventario](../tools/hwinfo/README.md) en los tres portátiles y devolver los JSON.

## Datos del entorno en la nube

- Cada sesión empieza sin QEMU: ejecutar `tools/setup-dev.sh`.
- No hay KVM, así que QEMU emula: sin PCID, INVPCID, x2APIC, TSC-deadline ni núcleos P/E. GitHub Actions sí tiene KVM.
- Las cifras de tiempo de la nube y de CI no sirven como rendimiento.
- PowerShell se descarga de `packages.microsoft.com` (paquete `powershell`).
