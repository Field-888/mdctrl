//! Lines and columns of many places in one source.

use mdctrl_protocol::SourcePosition;
use mdctrl_render::{ByteSpan, SourceError, SourceMap};

/// Same as [`SourceMap::position`], without counting a long line from its start every time.
///
/// Fast as long as each place is near the one before.
pub(crate) struct Positions<'a> {
    source: &'a SourceMap,
    last: Option<Place>,
}

/// Place that was computed last.
#[derive(Clone, Copy)]
struct Place {
    offset: u32,
    position: SourcePosition,
    /// The whole line without its ending.
    line: ByteSpan,
}

impl<'a> Positions<'a> {
    pub(crate) fn new(source: &'a SourceMap) -> Self {
        Self { source, last: None }
    }

    pub(crate) fn source(&self) -> &'a SourceMap {
        self.source
    }

    pub(crate) fn position(&mut self, offset: u32) -> Result<SourcePosition, SourceError> {
        let near = self
            .last
            .filter(|last| last.line.start() <= offset && offset <= last.line.end());
        let Some(last) = near else {
            let position = self.source.position(offset)?;
            let line = self.source.line_range(position.line());
            self.last = line.map(|line| Place {
                // Inside of a line ending the position is that of its start.
                offset: offset.min(line.end()),
                position,
                line,
            });
            return Ok(position);
        };
        let (start, end) = (last.offset.min(offset), last.offset.max(offset));
        let between = self.source.slice(ByteSpan::new(start, end)?)?;
        let count = u32::try_from(between.chars().count()).unwrap_or(u32::MAX);
        let column = last.position.column();
        let column = if offset < last.offset {
            column.saturating_sub(count)
        } else {
            column.saturating_add(count)
        };
        let position = SourcePosition::new(last.position.line(), column)
            .map_err(|_| SourceError::OutOfBounds { offset })?;
        self.last = Some(Place {
            offset,
            position,
            ..last
        });
        Ok(position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pair of places, forwards and backwards, and also offsets that are no places.
    #[test]
    fn the_result_does_not_depend_on_the_place_before() {
        for text in [
            "",
            "ab",
            "中文 e\u{301}\n\n👩‍👧x\r\n尾\r单独\n",
            "\u{feff}# 标题\r\n正文",
        ] {
            let source = SourceMap::new(text.into()).unwrap();
            let end = u32::try_from(text.len()).unwrap() + 2;
            for first in 0..end {
                for second in 0..end {
                    let mut positions = Positions::new(&source);
                    for offset in [first, second, first] {
                        let found = positions.position(offset).ok();
                        assert_eq!(found, source.position(offset).ok(), "{text:?} {offset}");
                    }
                }
            }
        }
    }
}
