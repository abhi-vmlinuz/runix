use std::io;

// Tag zero is reserved for the fixed event-loop descriptors.
const TAG_SHIFT: u32 = 60;
const SERIAL_LIMIT: u64 = 1 << TAG_SHIFT;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Registry {
    Control = 1,
    Logs,
    Notify,
    Sockets,
}

impl Registry {
    pub fn owns(self, token: u64) -> bool {
        token >> TAG_SHIFT == self as u64
    }
}

pub struct TokenAllocator {
    registry: Registry,
    next: u64,
}

impl TokenAllocator {
    pub fn new(registry: Registry) -> Self {
        Self { registry, next: 0 }
    }

    /// Never recycle tokens: an already-queued event may outlive its fd.
    pub fn allocate(&mut self) -> io::Result<u64> {
        if self.next == SERIAL_LIMIT {
            return Err(io::Error::other("epoll registry token space exhausted"));
        }
        let token = ((self.registry as u64) << TAG_SHIFT) | self.next;
        self.next += 1;
        Ok(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_boundaries_are_disjoint_and_never_wrap() {
        let registries = [
            Registry::Control,
            Registry::Logs,
            Registry::Notify,
            Registry::Sockets,
        ];
        for registry in registries {
            let mut tokens = TokenAllocator::new(registry);
            let first = tokens.allocate().unwrap();
            tokens.next = SERIAL_LIMIT - 1;
            let last = tokens.allocate().unwrap();
            assert_eq!(last - first, SERIAL_LIMIT - 1);
            for other in registries {
                assert_eq!(other.owns(first), other == registry);
                assert_eq!(other.owns(last), other == registry);
                assert!(!other.owns(3));
            }
            assert!(tokens.allocate().is_err());
            assert!(tokens.allocate().is_err());
        }
    }
}
