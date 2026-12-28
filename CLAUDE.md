# miso (nombre en clave)

Sistema operativo de escritorio x86_64 con kernel propio. Especificación completa: [docs/SPEC.md](docs/SPEC.md).

**Al empezar cada sesión** lee `docs/SPEC.md` y `docs/STATE.md`. **Al terminar**, actualiza `docs/STATE.md`.

## Reglas permanentes

- Prioridades: no perder datos ni dañar equipos > estabilidad > rendimiento > compatibilidad > aspecto.
- Habla con el usuario en español. Código, comentarios y commits, en inglés.
- Todo se prueba antes en QEMU. En hardware real, los discos internos son de solo lectura hasta la fase 12.
  Nunca escribir variables UEFI, firmware, voltajes, límites térmicos ni ventiladores.
- No decir que algo funciona sin haberlo ejecutado y enseñado la salida. Lo temporal se marca `STUB` y se
  apunta en `STATE.md`. Lo no probado en los portátiles se marca `sin probar en hardware real`.
- Kernel sin dependencias externas: solo `core` y `alloc`. Cualquier dependencia nueva fuera de la lista de
  `SPEC.md` necesita permiso previo. `unsafe` siempre con comentario `SAFETY:`.
- No inventar registros ni direcciones: citar el manual y la sección en el código.
- Tras tres intentos fallidos distintos, parar y dar opciones.
- Una rama por tarea y pull request; fusiona solo el usuario. No reescribir `main` ni cambiar los ajustes o la
  visibilidad del repositorio. No subir secretos, números de serie, imágenes de disco ni binarios grandes.

## Comandos

```sh
pwsh -NoProfile -File tools/hwinfo/tests/Test-HardwareInventory.ps1   # pruebas del script de inventario
```

El resto (compilar, imagen, QEMU) se añadirá al crear `xtask`.
