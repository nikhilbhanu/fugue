{-# LANGUAGE OverloadedStrings #-}

-- K-Pattern oracle — TidalCycles reference side.
--
-- Builds a pattern from a shared JSON spec (the same grammar the Rust K-Pattern
-- test emits), queries it over a span, and prints its events so the goldens
-- generator can freeze them. TidalCycles' pattern algebra is the canonical
-- reference fugue implements; any divergence is a bug or a logged divergence
-- row — the pattern-world twin of the Faust oracle.
--
-- Usage:
--   tidal-oracle '<spec-json>' <b_num> <b_den> <e_num> <e_den>
--   tidal-oracle --version     (prints the linked Tidal version)
--
-- Spec grammar (JSON), values are integers; shifts carry a fraction string:
--   ["pure", n] | ["fastcat", s, …] | ["slowcat", s, …] | ["stack", s, …]
--   ["fast", n, s] | ["slow", n, s] | ["rev", s]
--   ["late", "p/q", s] | ["early", "p/q", s]
--   ["iter", n, s] | ["palindrome", s]
--   ["offrev", "p/q", s] | ["everyrev", n, s] | ["chunkrev", n, s]
--   ["withinrev", "b/d", "e/d", s] | ["swingby", "x/d", n, s]
--   ["mini", "<1 2>*2"]  (a mini-notation string, parsed by Tidal's own parser)
--
-- Output: one `EV` line per event:
--   EV <value> <whole> <part>
-- where <whole>/<part> are `signedNum/den..signedNum/den`, or `~` for a
-- continuous event's absent whole.

module Main where

import qualified Data.Aeson                 as A
import qualified Data.ByteString.Lazy.Char8 as BL
import           Data.Maybe                 (fromMaybe)
import           Data.Scientific            (toBoundedInteger)
import qualified Data.Text                  as T
import qualified Data.Vector                as V
import           Sound.Tidal.Context
import           System.Environment         (getArgs)

-- ── spec decoding ──────────────────────────────────────────────────────────

asInt :: A.Value -> Int
asInt (A.Number n) = fromMaybe (error "not an int") (toBoundedInteger n)
asInt _            = error "expected number"

asFrac :: A.Value -> Rational
asFrac (A.String s) = parseFrac (T.unpack s)
asFrac _            = error "expected fraction string"

parseFrac :: String -> Rational
parseFrac s = case break (== '/') s of
  (n, '/' : d) -> read n % read d
  (n, "")      -> read n % 1
  _            -> error "bad fraction"

arr :: A.Value -> [A.Value]
arr (A.Array v) = V.toList v
arr _           = error "expected array"

tag :: A.Value -> String
tag v = case arr v of
  (A.String t : _) -> T.unpack t
  _                -> error "spec has no tag"

ag :: A.Value -> [A.Value]
ag = drop 1 . arr

-- ── build a Tidal pattern from a spec ──────────────────────────────────────

build :: A.Value -> Pattern Int
build v = case tag v of
  "pure"       -> let [n] = ag v in pure (asInt n)
  "fastcat"    -> fastcat (map build (ag v))
  "slowcat"    -> slowcat (map build (ag v))
  "stack"      -> stack (map build (ag v))
  "fast"       -> let [n, s] = ag v in fast (pure (toTime n)) (build s)
  "slow"       -> let [n, s] = ag v in slow (pure (toTime n)) (build s)
  "rev"        -> let [s] = ag v in rev (build s)
  "late"       -> let [f, s] = ag v in rotR (asFrac f) (build s)
  "early"      -> let [f, s] = ag v in rotL (asFrac f) (build s)
  "iter"       -> let [n, s] = ag v in iter (pure (asInt n)) (build s)
  "palindrome" -> let [s] = ag v in palindrome (build s)
  "everyrev"   -> let [n, s] = ag v in every (pure (asInt n)) rev (build s)
  "chunkrev"   -> let [n, s] = ag v in chunk (pure (asInt n)) rev (build s)
  "withinrev"  -> let [b, e, s] = ag v in within (asFrac b, asFrac e) rev (build s)
  "swingby"    -> let [x, n, s] = ag v in swingBy (pure (asFrac x)) (pure (toTime n)) (build s)
  "offrev"     -> let [f, s] = ag v in off (pure (asFrac f)) rev (build s)
  "mini"       -> case ag v of
                    [A.String s] -> parseBP_E (T.unpack s)
                    _            -> error "mini expects one string"
  t            -> error ("unknown spec head: " ++ t)
  where
    toTime :: A.Value -> Time
    toTime = fromIntegral . asInt

-- ── query + print ──────────────────────────────────────────────────────────

frac :: Rational -> String
frac r = show (numerator r) ++ "/" ++ show (denominator r)

spanStr :: Arc -> String
spanStr (Arc b e) = frac b ++ ".." ++ frac e

printEv :: Event Int -> IO ()
printEv ev =
  putStrLn ("EV " ++ show (value ev) ++ " " ++ w ++ " " ++ spanStr (part ev))
  where
    w = maybe "~" spanStr (whole ev)

main :: IO ()
main = do
  as <- getArgs
  case as of
    ["--version"] -> putStrLn tidal_version
    (specJson : bn : bd : en : ed : _) -> do
      let spec = fromMaybe (error "bad spec json")
                   (A.decode (BL.pack specJson) :: Maybe A.Value)
          b    = read bn % read bd :: Rational
          e    = read en % read ed :: Rational
      mapM_ printEv (queryArc (build spec) (Arc b e))
    _ -> error "usage: tidal-oracle '<spec-json>' bn bd en ed"
