<!--
Copyright 2027 V01D-RST

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

    http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
-->

# Alisio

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

- Todo archivo nuevo empieza con el aviso de la licencia Apache-2.0, `Copyright 2027 V01D-RST`, copiado de otro del mismo tipo. Lo comprueba
  `cargo xtask check` con `xtask/src/notice.rs`, que dice cuáles no lo llevan. Lo que sea de otros conserva el suyo.
- Las decisiones de arquitectura están en [docs/adr/](docs/adr/README.md). Cambiar una exige un ADR nuevo.

## Comandos

```sh
tools/setup-dev.sh      # una vez por sesión en la nube: QEMU, OVMF y utilidades
cargo xtask check       # formato, avisos, licencia, pruebas unitarias y escenarios de QEMU; lo mismo que CI
cargo xtask test        # igual, sin formato ni avisos
cargo xtask boot        # solo los escenarios de QEMU; `boot crash` elige los que tengan ese texto en el nombre
cargo xtask measure     # mide el rendimiento y guarda una fila en docs/rendimiento
cargo xtask run         # arranca una vez, teclea `medir` y `reiniciar`, y muestra el puerto serie; `run test=null` provoca un fallo
cargo fmt --all
pwsh -NoProfile -File tools/hwinfo/tests/Test-HardwareInventory.ps1
```

## Dónde está cada cosa

- `abi/src/boot.rs`: contrato entre cargador y kernel. Al cambiarlo, subir `VERSION`.
- `docs/pruebas/`: instrucciones y resultado de cada prueba en un portátil. La imagen publicada (`cargo xtask image`) lleva
  `report=always`, y el registro vuelve en `LOG01.TXT` o, si el equipo no conserva la RAM (#38), en los códigos QR de la pantalla. Sus
  órdenes de PowerShell se prueban en Windows con `usb-windows.yml`.
- `.github/workflows/release.yml` publica una versión en Releases. **Lo lanza solo el usuario**, nunca Claude: ver
  `docs/pruebas/README.md`. Desde una sesión en la nube no se pueden crear versiones.
- `abi/src/crash_log.rs`: formato del registro que sobrevive al reinicio. Lo escribe el kernel y lo guarda
  `boot/src/crash_report.rs`. Fuera del cargador, solo escribe en un disco `log-saver`.
- `kernel/core/src/log_codes.rs`: el registro como códigos QR en la pantalla (ADR 0011), con el codificador de `qr.rs`. Las pruebas los leen
  con `xtask/src/codes.rs`.
- `boot/`: lógica probada en `lib.rs`; lo que toca el firmware, en `main.rs`, `firmware.rs` y `uefi.rs`.
- `abi/src/program.rs`: contrato entre kernel y programas. `user/`: la biblioteca del sistema, `init` (el primer programa), el servicio
  `log`, `console`, `keyboard`, `shell`, `measure` (las medidas), y los de las pruebas: `probe`, con un módulo por tema, y `adder`. Los
  permisos de cualquier ejecutable los comprueba `libs/elf/src/image.rs`.
- Servicios (ADR 0013): `user/src/services.rs` es la tabla de `init`, y `manager.rs`, quien los arranca, vigila y cierra. Un programa sabe
  qué puede usar por los nombres de `birth.rs`. Para pedir algo, `doors.rs`; para atender, `server.rs`, que no se fía de los clientes. Se
  escribe con `log!`, que en las pruebas también funciona sin permiso; quien lo enseña lo sigue con `log/follow.rs`. Se prueban con
  `probe/services.rs`.
- Intérprete de órdenes (ADR 0017): `user/src/bin/shell.rs`. Qué entiende, en `shell.rs`, y todo lo que dice, en `shell/spanish.rs`. Lo que
  se le puede pedir a `init`, en `manager/requests.rs`; solo a quien la tabla da permiso con `asks_init`. El sistema se reinicia cuando
  `init` termina con `RESTART`. Un programa que arranca otros usa `children.rs`, y para uno solo, `programs::start_one`; los servicios los
  conocen por una presentación (`server.rs`): quién es un cliente se comprueba con `Client::is`, nunca por su nombre. Pruebas:
  `probe/family.rs` y `probe/requests.rs`.
- Drivers (ADR 0014): `kernel/src/devices.rs` da un dispositivo a un programa y lo para cuando termina; `devices/interrupts.rs`, sus avisos.
  Lo que dice la especificación de PCIe está en `kernel/core/src/pci/`, y se prueba allí con dispositivos simulados. Desde un programa,
  `user/src/devices.rs`, que explica **en qué orden arranca un driver**. Quién lleva cada dispositivo lo dice el campo `drives` de la tabla
  de `init` (`manager/drivers.rs`). Ejemplo: `probe/edu.rs`, `probe/drivers.rs` y `user/src/keyboard/driver.rs`. Escenarios:
  `cargo xtask boot device`.
- USB (ADR 0018): `user/src/usb/` es el driver del controlador, con funciones `async` que hace avanzar `turns.rs`: `start.rs`, `ports.rs`,
  `hubs.rs` y `devices.rs`, por capas. Se prueba con el controlador simulado de `tests/model.rs` y los dispositivos de `tests/gadgets.rs`, más
  estrictos que QEMU: lo que la norma exija, añadirlo allí. `USB_TRACE=1` enseña cada paso. Lo que un driver puede pedir por la puerta de su
  interfaz está en `door.rs`, y quién lo atiende, en `service.rs`. `init` se entera de lo que se conecta por `manager/requests.rs`, solo de
  quien la tabla dice `finds_devices`; la puerta cerrada significa que ya no está. Ejemplo de driver: `user/src/keyboard/usb.rs`. Pruebas:
  `probe/finders.rs`, `probe/usb.rs` y `cargo xtask boot USB`.
- Discos USB (ADR 0019): `user/src/storage/`, de abajo arriba: `bulk_only.rs`, `disk.rs`, `gpt.rs` y `service.rs`, con un USB simulado en
  `tests/stick.rs`. Lo que se le puede pedir a una partición, en `door.rs`. **Quién puede escribir se decide una sola vez**, en
  `manager/boot.rs`: cada partición tiene dos puertas, e `init` solo da la de escritura para la del arranque. Pruebas: `probe/disks.rs`.
- Registro en el USB (ADR 0019): `user/src/log/saver.rs` decide cuándo, y `libs/fat/` escribe en FAT32 sin tocar lo que ya hay. **En esa
  biblioteca el orden de las escrituras es lo que evita perder datos:** cambiarlo exige repetir sus pruebas, que cortan la luz en cualquier
  momento.
- Pantalla y teclado PS/2 (ADR 0016): el kernel los da como un `Device` más, `kernel/src/devices/built_in.rs` (los de PCIe, en `on_pci.rs`).
  Qué puede pedir el driver al controlador, en `kernel/core/src/keyboard_controller.rs`: una lista cerrada, porque otras órdenes reinician el
  equipo. Mientras un programa tiene la pantalla, el kernel no la toca, salvo si falla (`console.rs`).
- Consola: `user/src/console.rs` es lo que se le puede pedir; `console/desk.rs`, quién recibe cada línea, y `spanish.rs`, `typing.rs` y
  `line.rs`, de las teclas al texto. El driver, en `user/src/keyboard/`, probado con un controlador simulado más estricto que QEMU.
  Escenarios que teclean, con `typed`: `cargo xtask boot keyboard`; qué teclas pulsa QEMU para cada letra, en `xtask/src/keyboard.rs`. Todos
  los que usan `init` tienen que pedir el reinicio para acabar; si no dicen otra cosa, teclean `medir` y `reiniciar`.
- La pila de un programa es de 64 KiB y no hay montón: lo grande va en un `static`, como `desk::Memory`.
- IOMMU (ADR 0014): `kernel/src/iommu.rs` dice qué ve cada dispositivo; cómo se le ordena, en `kernel/core/src/iommu/`, que se prueba con la
  unidad simulada de `tests/model.rs`. Es más estricta que QEMU: lo que el manual exija y QEMU no compruebe, añadirlo allí. `iommu=off` en
  la línea de órdenes la desactiva.
- `abi/src/archive.rs`: `PROGRAMS.BIN`, con los programas que arranca `init`. Los arranca `user/src/programs.rs`: el kernel solo
  carga el primero. Un programa nuevo se añade en `user/Cargo.toml` y en `xtask/src/build.rs`.
- `kernel/arch/x86_64/src/gateway.rs`: entrada y salida de los programas. Lo que haya en `Gateway`, en la sección `.entry` y en la
  IDT lo puede leer un programa en CPU con Meltdown: nada secreto ni de otro programa.
- `kernel/src/program.rs` carga el primer programa y `process.rs` los ejecuta todos. `calls.rs` y `calls/` atienden sus llamadas. Los
  identificadores están en `kernel/core/src/handles.rs`. Soltar un objeto puede liberar mucho: nunca con un `Lock` retenido.
- Nuestros programas ocupan los últimos 512 GiB de sus direcciones (`UPPER_PART`); lo de abajo es para los de otros sistemas. Por
  eso se compilan desde `user/`, con su propio `.cargo/config.toml`. Lo explica el ADR 0008, y también la copia de espacios.
- `kernel/src/view.rs`: qué ve un hilo, que puede ser también la memoria del programa de otro sistema que ejecuta con
  `kernel/src/calls/guests.rs`. Las llamadas usan `View`, nunca el espacio del proceso.
- `kernel/core/src/page_users.rs`: cuántos tienen cada página. En una zona `COPIED`, antes de escribir hay que pasar por
  `Space::allow_write`, que explica en qué orden se hace todo.
- `kernel/src/space.rs` es la memoria de los programas, y `kernel/core/src/regions.rs`, qué hay en cada dirección. Una dirección que
  viene de un programa nunca se usa directamente: `Space::read`. Al quitar memoria, avisar a las demás CPU antes de liberarla.
- Lo que se reserva por cuenta de un programa va con un `memory::Room`, para que al kernel siempre le quede memoria. Se suelta
  antes de esperar a nada.
- `kernel/src/groups.rs`: los grupos de programas (ADR 0012). Cada uno tiene su montón y su cuenta (`kernel/core/src/accounts.rs`), y cada
  página, un dueño. Lo que se reserva mientras se atiende a un hilo lo paga su grupo: si debe pagarlo otro, o el kernel, `accounts::under`.
  Desde un programa, `user/src/groups.rs`.
- `kernel/core/src/waits.rs`: quién espera a qué y quién presta su importancia a quién, para eventos, canales, respuestas y futex. Se
  prueba con una simulación y con `waits/tests/concurrent.rs`: reproducir allí cualquier aviso perdido. Ninguna operación puede ser
  cuadrática. Cada cosa tiene su candado, y se cogen en el orden que explica el módulo (ADR 0009), antes que los de hilos, montón y
  páginas. `kernel/src/waits.rs` lo conecta a los hilos. Soltar un canal o una respuesta coge candados.
- `kernel/core/src/interleavings.rs`: prueba todos los órdenes en que varias CPU pueden hacer algo. Usarlo con cualquier lógica nueva
  que tenga más de un candado.
- `libs/paging/`: tablas de páginas, para el cargador y el kernel. `kernel/src/memory.rs`: qué mapea el kernel y dónde.
- `kernel/heap/`: el montón; `kernel/src/heap.rs` lo conecta a `alloc`. Si un tamaño viene de fuera del kernel, reservar con
  `try_reserve` y devolver el error: `Vec::push` y `Box::new` detienen el sistema si falta memoria.
- `kernel/src/interrupts.rs` y `time.rs`: interrupciones, reloj y temporizador. Mientras se retiene un `Lock` no hay
  interrupciones: no esperar a nada con uno en la mano, y menos a otra CPU.
- `kernel/src/cpus.rs`: datos propios de cada CPU. `kernel/src/startup.rs` las arranca, con el código de 16 bits de
  `kernel/arch/x86_64/src/startup.rs`.
- `kernel/src/threads.rs`: hilos. Quién usa cada CPU lo decide `kernel/core/src/scheduler.rs`, con una cola y un candado en cada una
  (ADR 0010). Se prueba con una simulación y con `scheduler/tests/concurrent.rs`: reproducir allí cualquier fallo del reparto. Lo que
  las CPU ven sin candado está en `scheduler/board.rs`; las filas, en `queue.rs`, y lo que gasta cada grupo, en `share.rs`. Si hacen falta
  dos candados, antes el de la CPU con el número más bajo. Un hilo puede cambiar de CPU en cualquier momento, salvo con las interrupciones
  cortadas: no guardar `cpus::current()`.
- `kernel/core/src/locks.rs`: datos que solo se pueden tocar con el candado de otra cosa. Lo comprueba en cada uso.
- `kernel/core/src/cpu.rs`: funciones y vulnerabilidades de la CPU. Antes de usar una función nueva, añadirla ahí. Qué se activa
  contra cada vulnerabilidad lo decide `protection.rs`.
- `kernel/core/`: lógica sin hardware, con pruebas. `kernel/arch/x86_64/`: instrucciones y puertos.
- `libs/text/`: la fuente, dibujada a mano en `font.txt`, y la terminal, que solo dibuja lo que cambia. Los usan el kernel, la consola y
  `xtask`, que lee así las capturas de pantalla. Quedan en `target/alisio/*.ppm`.
- `user/src/bin/measure` y `xtask/src/measure.rs`: las medidas. El programa lo arranca la orden `medir`. Una nueva se explica en
  `docs/rendimiento/README.md`.
- `xtask/src/scenarios.rs`: qué debe pasar en cada arranque. Un fallo corregido añade aquí su escenario. Lo que salió queda en
  `target/alisio/*.txt`. `typed` teclea cuando ve un texto; `steps`, lo mismo en orden y una sola vez, y lo que va entre llaves es una orden
  para QEMU: `{device_add usb-kbd,id=first,port=2}`. `sticks` conecta otros USB, que tienen que acabar idénticos, y `logs` dice qué registros
  deben quedar en el del arranque, cuyos demás archivos no pueden cambiar. Lo que QEMU no sabe emular se exige con `output_with_kvm`,
  que solo se comprueba en CI.
- Cuando a un escenario se le acaba el tiempo, su salida termina con lo que hacía cada CPU y cada hilo (`kernel/src/selftest/stuck.rs`), con los
  registros y las interrupciones pendientes que da QEMU, y con nombres en lugar de direcciones (`xtask/src/names.rs`). Empezar por ahí, y
  por lo que dijo QEMU, al final, tras `== QEMU:`. «again» en la salida significa que falló KVM, no el sistema (`End::HostFailed`).
- El código solo para pruebas va tras la opción `qemu` del kernel y no llega a la imagen publicada.
