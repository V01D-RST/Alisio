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

# 0004. Arranque propio, diagnóstico sin puerto serie y discos protegidos

Aceptada el 2026-12-28.

## Opciones

| Opción | A favor | En contra |
|---|---|---|
| Limine u otro cargador existente | Ahorra semanas | Dependencia externa en la pieza más delicada |
| Kernel como ejecutable UEFI único | Simple | Complica las dos copias A/B |
| **Cargador propio y kernel aparte** | Control total, A/B natural | Más trabajo inicial |

## Decisión

**Arranque**
- El cargador está en `\EFI\BOOT\BOOTX64.EFI`, la ruta estándar para USB, y lee `\ALISIO\KERNEL.ELF` de su misma partición.
- No escribe variables UEFI: su código ni siquiera incluye las funciones para hacerlo.
- Rechaza un kernel con memoria escribible y ejecutable a la vez, y lo mapea con los permisos de cada sección.
- El contrato entre cargador y kernel está en `abi/src/boot.rs` y lleva número de versión.

**Diagnóstico en los portátiles** (el estado de cada parte está en [`STATE.md`](../STATE.md))
- Pantalla de error legible y registro en una zona de RAM reservada. Tras un reinicio en caliente, el cargador la guarda
  en el USB antes de seguir.
- Hay que comprobar en cada equipo que el firmware conserva esa memoria. Si la borra, queda la pantalla de error con un
  código QR. Cómo se hace: [0011](0011-registro-en-pantalla.md).

**Protección de los equipos**
- El driver NVMe (fase 2) solo admitirá una lista cerrada de comandos de lectura. Escribir exigirá a la vez una compilación
  de pruebas y que el controlador sea el de QEMU, con una prueba que compruebe el rechazo en cualquier otro caso.
- El código que solo sirve para pruebas exige la misma doble condición: opción de compilación `qemu` y CPU que se
  identifique como QEMU. `xtask` comprueba que la imagen publicada no lo contiene.

## Qué nos haría cambiar de idea

Que el firmware de algún portátil no arranque con nuestro cargador tras tres intentos distintos.
