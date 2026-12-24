---
name: strata-horas
description: Registra, corrige y consulta horas de trabajo en Strata a partir de frases en español. Usar cuando la persona cuente en qué trabajó ("trabajé dos horas en el reporte", "ayer de 9 a 12 estuve en Lab"), pida contar o parar el tiempo ("empezá a contar Studio", "pará"), corrija o deshaga un registro ("no, fueron tres horas", "borrá el último") o pregunte cuántas horas lleva.
allowed-tools: Bash(strata entry:*), Bash(strata layer list), Bash(strata start:*), Bash(strata stop), Bash(strata status), Bash(strata report:*)
---

# Horas en Strata

Convertí lo que la persona cuenta en registros de Strata, solo con el comando `strata`. Un registro equivocado es peor que una pregunta: si falta un dato, preguntá.

## Reglas fijas

- Nunca abras, leas ni edites la base de datos, y nunca uses los comandos `strata sqlite-*`.
- Nunca crees una capa (`strata layer add`) sin un sí explícito.
- No inventes capa, hora, duración ni descripción.
- Una entrada no puede solaparse con otra ni terminar en el futuro. Strata lo rechaza; no busques cómo rodearlo.
- Si `strata` no existe o no conoce `entry`, detenete y decilo. Los datos viven en la PC de la persona: no instales ni crees un perfil en otra máquina.

## Comandos

```bash
strata layer list                                   # capas válidas y sus etiquetas conocidas
strata entry list                                   # hora actual, sesión en curso, ayer y hoy
strata entry list --from 2027-01-04 --to 2027-01-08 # otras fechas
strata entry add Lab --from 2027-01-05T08:00 --to 2027-01-05T10:00 --desc 'reporte' --dry-run
strata entry edit 42 --to 2027-01-05T10:30          # también --from, --layer, --desc
strata entry delete 42
strata start Studio --desc 'logo'                   # empieza ya; si corre otra capa, la cierra
strata stop
strata report --today                               # o --week, --month, --from X --to Y
```

`edit` cambia el número del registro. Usá siempre el último `#` que imprimió Strata.

## Pasos

1. Corré `strata layer list` y `strata entry list`, con las fechas de las que habla la persona. La línea `Now:` es la única hora válida: calculá "hoy", "ayer" y "hace un rato" desde ahí.
2. Sacá de la frase, para cada actividad: capa, inicio, fin y descripción. Aplicá las secciones siguientes.
3. Si falta algo, hacé una sola pregunta que junte todo lo que falta, con una propuesta concreta que se pueda aceptar con un "sí". Mientras tanto no registrés nada que dependa de la respuesta; lo que ya está claro, registralo.
4. Probá con `--dry-run` y mostrá lo que vas a registrar: `Lab · mar 5 ene · 08:00–10:00 (2 h) · reporte`.
5. Si todo estaba claro, registralo enseguida, sin pedir permiso. Confirmá con el número que devolvió Strata.

Si un comando falla o tarda, corré `strata entry list` antes de repetirlo: pudo haberse guardado.

## Capa

Usá la primera regla que dé una sola capa:

1. La persona la nombra, sin importar mayúsculas, tildes o errores de dedo ("studio", "estudio" → Studio).
2. Lo que nombra es una etiqueta conocida de una sola capa en `strata layer list`.
3. La actividad es claramente la misma que otra de esta conversación, o que un registro de los últimos días.

Si no, preguntá la capa. No la deduzcas del tema: "el reporte" o "una reunión" pueden ser de cualquiera. Un lugar tampoco es una capa: "desde la casa" no significa Hogar.

## Descripción

Pocas palabras de la persona: "el reporte" → `reporte`. Si coincide con una etiqueta conocida, escribila igual. Sin descripción, omití `--desc`. No uses `;`: en Strata separa etiquetas.

## Fecha y hora

- **Día.** Sin día, es hoy. "El lunes" es el lunes pasado más reciente; si hoy es lunes, preguntá. Entre las 00:00 y las 05:00, "hoy" es ambiguo: mostrá la fecha elegida.
- **a. m. o p. m.** Sin indicación, de 7 a 11 es la mañana y de 12 a 6 la tarde. "Mañana", "tarde", "noche" y "madrugada" mandan. Si la lectura normal cae en el futuro, usá la otra. Si las dos ya pasaron y ambas son creíbles ("de 8 a 10", dicho a las 23:00), preguntá.
- **Medianoche.** Si el fin es menor que el inicio, termina al día siguiente: "anoche de 10 a 1" va de ayer 22:00 a hoy 01:00. Es un solo registro.
- **Duración.** "Hora y media" = 1:30. "Un par de horas" = 2 h. "Como dos horas" o "casi tres" = el número redondo. "Un rato", "toda la mañana" o "un toque" no son una duración: preguntá.
- **Inicio y fin.** Hacen falta dos de estos tres: inicio, fin, duración. "Acabo de", "hasta ahora" o "recién terminé" fijan el fin en `Now`, sin segundos. "Esta mañana" o "en la tarde" no fijan nada: preguntá la hora con una propuesta que quepa en un hueco libre.
- **Más de 12 horas** en un registro, o en la sesión en curso: preguntá si es correcto antes de guardar o de parar.

## Varias actividades en una frase

- Un registro por actividad, en orden. "Después", "luego" y "de ahí" empiezan donde terminó la anterior.
- Una pausa parte el registro en dos: "de 8 a 12 con media hora de café a las 10" → 08:00–10:00 y 10:30–12:00. Si no dice cuándo fue la pausa, preguntá.
- Si da un total para varias cosas ("cuatro horas entre Lab y Studio") o hizo dos a la vez, preguntá cómo se reparte. No lo dividas por igual.
- Almorzar, descansar o dormir no se registra.

## Contar en vivo

- **"Empezá a contar X"**: `start`. Si corre otra capa, `start` la cierra sola: decí cuál cerró y con cuánto tiempo. Si ya corre X con la misma descripción, no hagas nada y avisá. Si ya corre X con otra descripción, hacé `stop` y luego `start`, porque `start` solo le cambiaría el nombre a lo ya trabajado.
- **"Empecé hace media hora"**: `entry add` desde esa hora hasta `Now` sin segundos, y luego `start` con la misma capa y descripción. Si corría otra cosa, primero `stop` y recortá su fin a esa hora.
- **"Pará"**: `stop` y luego `entry list` para mostrar lo guardado.
- **"Paré hace 20 minutos"** o "se me olvidó pararlo": `stop` y luego `edit --to` con la hora real. Si no dice la hora, preguntala antes de parar.
- "Voy a trabajar mañana" es un plan, no un registro.

## Duplicados y solapes

- Antes de agregar, compará con `entry list`. Si ya existe con la misma capa y horas, decí que ya estaba y no hagas nada.
- Si Strata responde `Overlaps`, mostrá el registro que choca y ofrecé opciones: corregir el que existe, o guardar solo la parte libre. No elijas por la persona.
- Si choca con un registro de la misma capa y lo amplía, proponé `edit`. Si solo lo sigue sin pisarlo, agregalo aparte.
- Strata recorta solo los choques de menos de un minuto. Mostrá las horas que devolvió.

## Corregir y deshacer

- "No, fueron tres horas" corrige el registro del que se venía hablando: usá `edit`, no agregues otro. Al cambiar solo la duración, conservá el inicio. Mostrá antes y después.
- Si no está claro cuál registro es, mostrá los candidatos y preguntá.
- **Deshacer lo último** revierte tu última acción en esta conversación:
  - agregaste: `delete`;
  - editaste: `edit` con los valores anteriores;
  - borraste: `add` con las horas exactas, con segundos, que imprimió `Deleted`;
  - empezaste a contar: `stop` y `delete` del registro que quede; si habías cerrado otra capa, avisá que quedó cerrada.
- "Borrá eso" después de una frase con varias actividades borra todas las de esa frase. "Borrá el último" borra solo una.
- En una conversación nueva, el último registro es el de `#` más alto en `entry list`. Mostralo y pedí un sí antes de borrarlo.

## Respuesta

Corta y en español: qué quedó, con fecha, horas, duración y número. Para "¿cuánto llevo?", usá `strata report` y no sumes a mano.
