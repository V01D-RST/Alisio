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

# Prueba 1: arrancar en el Lenovo LOQ 15IAX9

Unos 15 minutos. Comprueba que Alisio arranca en un portátil de verdad, que muestra texto, que usa todos los núcleos y que puede dejar
su registro en el USB.

**Qué toca y qué no:**

- El USB se borra entero al grabarlo. Es el único disco en el que se escribe.
- Alisio no tiene todavía ningún driver de disco: no puede leer ni escribir los internos. El cargador solo escribe un archivo de texto,
  y solo en el USB del que arrancó.
- No cambia ajustes del firmware, voltajes, límites térmicos ni ventiladores.

## Antes de empezar

- Copia de seguridad hecha, y BitLocker desactivado o con su clave guardada.
- **El USB confirmado conmigo.** No lo grabes hasta entonces.
- El cargador del portátil enchufado. Sin monitores externos ni otros USB de almacenamiento.
- Un móvil para hacer fotos.

## 1. Descargar y comprobar

1. Descarga la imagen, el archivo `.img`, de la versión preliminar en Releases.
2. Abre PowerShell y escribe esto, con el nombre del archivo que has descargado:

   ```powershell
   Get-FileHash "$HOME\Downloads\NOMBRE.img"
   ```

   El resultado tiene que ser igual al SHA-256 publicado junto a la imagen. Si no lo es, no sigas.

## 2. Grabar el USB

1. Descarga [Rufus](https://rufus.ie/es/) de su página oficial. No se instala: basta con abrirlo.
2. En **Dispositivo**, elige el USB que hemos confirmado. Comprueba el nombre y el tamaño.
3. En **Elección de arranque**, pulsa **Seleccionar** y elige la imagen. No cambies nada más.
4. Pulsa **Empezar**. Rufus avisa de que se perderá todo lo que haya en ese dispositivo: lee el nombre otra vez antes de aceptar.
5. Si Windows ofrece formatear el disco, di que no.

Si Rufus no acepta la imagen o no muestra el USB, para y dímelo.

## 3. Arrancar

1. Deja el USB puesto y elige **Reiniciar** en Windows. No uses Apagar: puede dejar Windows a medio cerrar.
2. En cuanto se apague la pantalla, pulsa **F12** varias veces (o Fn+F12) hasta que salga el menú de arranque.
3. Elige el USB. **Si no sale en la lista**, quítalo y vuelve a ponerlo sin salir del menú: en este portátil ha hecho falta siempre.

Si F12 no funciona, hay otras dos formas:

- En Windows: Configuración, Sistema, Recuperación, Inicio avanzado, **Reiniciar ahora**, y después **Usar un dispositivo**.
- Con el portátil apagado, pulsa con un clip el botón Novo, en un agujero de la parte de abajo, y elige el menú de arranque
  (*Boot Menu*).

Para el paso 4 solo sirve F12: con las otras dos el registro se pierde, porque la RAM se borra al apagar o al pasar por Windows. Si no
puedes usarla, haz la foto de este paso y salta al final del paso 4.

**Deberías ver** texto blanco sobre fondo oscuro, en pocos segundos, que termina más o menos así. Las cifras serán otras:

![Pantalla al terminar de arrancar](pantalla-1.png)

El programa que falla en medio (`failing on purpose`) lo hace a propósito.

**Haz una foto.** Tienes 60 segundos.

## 4. Guardar el registro

En este portátil el registro no se guardó [la primera vez](01-lenovo-resultado.md): la foto del paso 3 es lo importante.

1. El portátil se reinicia solo. Pulsa **F12** otra vez y elige el mismo USB. Si se te escapa y arranca Windows, el registro se
   pierde: repite desde el paso 3.
2. **Deberías ver** esto:

   ![Aviso de que el registro está guardado](pantalla-2.png)

3. **Haz otra foto** y mantén pulsado el botón de encendido 10 segundos para apagar.

Si en vez de ese aviso Alisio arranca de nuevo como en el paso 3, el registro se ha perdido al reiniciar. Es un resultado posible y
útil: apaga igual y dímelo. En ese caso basta con la foto.

## 5. Devolver el resultado

1. Quita el USB, arranca Windows y vuelve a ponerlo. No lo formatees aunque Windows lo ofrezca.
2. Abre PowerShell **como administrador** y pega esto. Busca nuestra partición por su identificador, así que no puede tocar otra, y copia
   los registros al Escritorio:

   ```powershell
   $p = Get-Partition | Where-Object Guid -eq '{a1151001-0001-4000-8041-4c4953494f00}'
   if (-not $p.DriveLetter) { $p | Add-PartitionAccessPath -AssignDriveLetter; $p = $p | Get-Partition }
   Copy-Item "$($p.DriveLetter):\ALISIO\*[0-9].TXT" ([Environment]::GetFolderPath('Desktop'))
   ```

3. Mándame **`LOG01.TXT`** (o `CRASH01.TXT`, si lo hay) y las fotos. El archivo solo tiene datos del modelo: CPU, memoria, tablas del
   firmware y tiempos. No lleva números de serie, nombres ni nada de tus discos.

## Si algo va mal

| Qué ves | Qué hacer |
|---|---|
| Un aviso de Secure Boot o de seguridad | No cambies nada. Apaga y dímelo |
| `ALISIO CANNOT START` | Foto, y apaga con el botón |
| Un panel rojo con `KERNEL PANIC` | Foto. Se reinicia en 60 segundos: elige el USB otra vez y guardará `CRASH01.TXT` |
| Pantalla negra o parada más de 2 minutos | Foto, y apaga con el botón. Dime qué fue lo último que viste |
| Se reinicia solo sin mensaje | Dímelo, y no insistas más de dos veces |

Apagar con el botón es seguro: Alisio no tiene nada abierto en ningún disco.
