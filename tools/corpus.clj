(ns corpus
  "The conformance corpus runner: runs every case of test/corpus/**/cases.edn against the
  `dwa` command (DWA_BIN, else target/debug/dwa).

  No case reaches the programs dwa asks about the person's own quota (`agy`): they are off PATH.

  The home folder of every case is `person` below its root, so none can read or write the
  person's own configuration.

  A case file holds
    {:repos {\"notes\" {:origin \"https://github.com/alice/notes.git\"}  ; a git repository (branch: main, or :branch / :detached)
             \"bare\"  {}                                            ; one without a remote
             \"remote.git\" {:bare true}                             ; a bare repository (branch: main), such as a sync repository
             \"notes/sub\" :dir}                                     ; a plain folder
     :cases [{:name \"...\" :satisfy [session/start ...]
              :steps [{:at \"2026-12-03T09:00:00Z\" :in \"notes\" :run [\"start\" ...] ...}]}]}

  Each case runs in a fresh folder: its own state (DWA_HOME), and the folders of :repos plus
  `_`, a folder in no repository, where steps run unless :in names another. In :run, :env,
  :stdin, :json, :json-has, :out-has and :err-has, a string starting with \"{root}\" is expanded to that
  case's canonical root path (with native path separators). A step's keys:
    :run    the arguments
    :exec   instead of :run, a program and its arguments, such as one :files wrote, which finds
            dwa's path in $DWA; a case with one is skipped on Windows, which runs no scripts
    :at     DWA_NOW for it, kept by the following steps until one gives another
    :env    more environment, such as {\"DWA_NOW\" \"garbage\"}; what an agent or a multiplexer
            sets in its own (`outer` below) is never passed on
    :stdin  what it reads on standard input: a string, or a map, given as JSON (default: nothing)
    :files  files to write first: from a path below the case's root to what it holds; one that
            starts with \"#!\" can be run, and `bin` is the first folder of PATH, so that
            {\"bin/agy\" \"#!/bin/sh\\n...\"} stands in for a program
    :keep   names for what its standard output holds, each with a regular expression whose
            group is it: {\"id\" \"run (\\\\w+)\"}; the following steps have it for {id}, in any string, and all
            of them dwa's path for {dwa}
    :holds  files that must then hold exactly this text, or nil: be missing, as :files names them
    :home   which state: a name, `main` unless given (each name is its own folder)
    :exit   :ok (default) or :fail (any non-zero status)
    :json   the exact JSON its standard output must hold
    :json-has  a JSON value the output must contain (maps by key, arrays item by item and as
            long, recursively)
    :out    the exact standard output, without surrounding whitespace, such as \"\"
    :out-has / :err-has  text its standard output / error must contain, or a vector of them
    :out-lacks           text its standard output must not contain, or a vector of them
    :err?   true: its standard error must say something; false: nothing
    :mv     [from to]: instead of running dwa, renames a path below the case's root, such as
            a sync repository to make it unreachable"
  (:require [babashka.fs :as fs]
            [cheshire.core :as json]
            [clojure.edn :as edn]
            [clojure.string :as str]
            [clojure.walk :as walk]))

(defn- bin []
  (or (System/getenv "DWA_BIN")
      (str (fs/absolutize (if (fs/windows?) "target/debug/dwa.exe" "target/debug/dwa")))))

(def ^:private outer
  "Variables of the environment the runner itself may run in, which would change what dwa does."
  ["TMUX" "TMUX_PANE" "CLAUDE_CODE_SESSION_ID" "CLAUDE_CODE_ENTRYPOINT" "CLAUDE_CONFIG_DIR"])

(defn- path-without
  "PATH without the folders that hold `program`, and with `first` before them."
  [program first]
  (->> (str/split (or (System/getenv "PATH") "") (re-pattern (java.util.regex.Pattern/quote fs/path-separator)))
       (remove #(or (str/blank? %) (fs/exists? (fs/path % program)) (fs/exists? (fs/path % (str program ".exe")))))
       (cons (str first))
       (str/join fs/path-separator)))

(defn sh
  "Runs `cmd` (a vector) in `dir` with `env` added and `stdin` (a string or nil) on its
  standard input, as {:exit :out :err}. Leaves finding the program to the OS: babashka's own
  lookup trips over odd PATH entries."
  [dir env cmd & [stdin]]
  (let [pb (ProcessBuilder. ^java.util.List (mapv str cmd))]
    (.directory pb (java.io.File. (str dir)))
    (let [e (.environment pb)]
      (doseq [k outer] (.remove e k))
      (doseq [[k v] env]
        (if (nil? v) (.remove e k) (.put e k v))))
    (let [proc (.start pb)
          out (future (slurp (.getInputStream proc)))
          err (future (slurp (.getErrorStream proc)))]
      ;; a command that does not read its input may have closed it already
      (try (with-open [in (.getOutputStream proc)]
             (when stdin (.write in (.getBytes ^String stdin "UTF-8"))))
           (catch java.io.IOException _))
      {:exit (.waitFor proc) :out @out :err @err})))

(defn- git [dir & args]
  (let [r (sh dir {} (into ["git"] args))]
    (when-not (zero? (:exit r)) (throw (ex-info (str "git " (str/join " " args) ": " (:err r)) {})))))

(defn- make-folders [root repos]
  (fs/create-dirs (fs/path root "_"))
  (doseq [[rel spec] (sort-by (comp count key) repos)
          :let [dir (fs/path root rel)]]
    (fs/create-dirs dir)
    (when (and (map? spec) (:bare spec))
      (git dir "init" "-q" "--bare" "-b" "main"))
    (when (and (map? spec) (not (:bare spec)))
      (git dir "init" "-q" "-b" (or (:branch spec) "main"))
      (when-let [o (:origin spec)] (git dir "remote" "add" "origin" o))
      (when (:detached spec)
        (git dir "-c" "user.name=Test" "-c" "user.email=test@example.com" "commit" "-q" "--allow-empty" "-m" "init")
        (git dir "checkout" "-q" "--detach")))))

(defn- expand-root [root x]
  (walk/postwalk
   (fn [v]
     (if (and (string? v) (str/starts-with? v "{root}"))
       (let [rest (subs v 6)]
         (cond
           (empty? rest) (str root)
           (str/starts-with? rest "/") (str (apply fs/path root (str/split (subs rest 1) #"/")))
           :else (str root rest)))
       v))
   x))

(defn- expand-kept [kept x]
  (walk/postwalk (fn [v] (if (string? v) (reduce (fn [s [k t]] (str/replace s (str "{" k "}") t)) v kept) v)) x))

(defn- write-files [root files]
  (doseq [[rel text] files
          :let [f (fs/path root rel)]]
    (fs/create-dirs (fs/parent f))
    (spit (str f) text)
    (when (str/starts-with? text "#!") (.setExecutable (fs/file f) true))))

(defn- check-files [root files]
  (for [[rel text] files
        :let [f (fs/path root rel)
              held (when (fs/exists? f) (slurp (str f)))]
        :when (not= held text)]
    (str rel " holds " (pr-str held) ", not " (pr-str text))))

(defn- contains-json? [actual expected]
  (cond
    (and (map? expected) (map? actual))
    (every? (fn [[k v]] (and (contains? actual k) (contains-json? (get actual k) v))) expected)
    (and (sequential? expected) (sequential? actual))
    (and (= (count expected) (count actual)) (every? true? (map contains-json? actual expected)))
    :else (= actual expected)))

(defn- texts [x] (if (sequential? x) x (when x [x])))

(defn- check-step [step {:keys [exit out err]}]
  (let [want-fail (= :fail (:exit step))
        parsed (delay (try (json/parse-string out) (catch Exception _ ::not-json)))]
    (cond-> []
      (and want-fail (zero? exit)) (conj "expected a failure, the command succeeded")
      (and (not want-fail) (not (zero? exit))) (conj (str "expected success, got exit " exit ": " (str/trim err)))
      (and (contains? step :json) (not= @parsed (:json step)))
      (conj (str "JSON differs\n      expected " (json/generate-string (:json step)) "\n      actual   " (str/trim out)))
      (and (contains? step :json-has) (not (contains-json? @parsed (:json-has step))))
      (conj (str "JSON lacks " (json/generate-string (:json-has step)) "\n      actual " (str/trim out)))
      (and (contains? step :out) (not= (str/trim out) (:out step)))
      (conj (str "output differs\n      expected " (pr-str (:out step)) "\n      actual   " (pr-str (str/trim out))))
      true (into (for [t (texts (:out-has step)) :when (not (str/includes? out t))] (str "output lacks " (pr-str t) ": " (str/trim out))))
      true (into (for [t (texts (:out-lacks step)) :when (str/includes? out t)] (str "output holds " (pr-str t) ": " (str/trim out))))
      true (into (for [t (texts (:err-has step)) :when (not (str/includes? err t))] (str "error lacks " (pr-str t) ": " (str/trim err))))
      (and (true? (:err? step)) (str/blank? err)) (conj "said nothing on standard error")
      (and (false? (:err? step)) (not (str/blank? err))) (conj (str "said on standard error: " (str/trim err))))))

(defn- run-case [file group {:keys [name steps]} repos]
  (let [root (fs/real-path (fs/create-temp-dir {:prefix "dwa-corpus-"}))]
    (try
      (make-folders root repos)
      (loop [[step & more] steps, i 1, at nil, kept {"dwa" (bin)}, fails []]
        (if-not step
          fails
          (let [step (expand-kept kept (expand-root root step))
                _ (write-files root (:files step))
                at (or (:at step) at)
                home (str (fs/path root (str "home-" (or (:home step) "main"))))
                env (merge {"DWA_HOME" home
                            "PATH" (path-without "agy" (fs/path root "bin"))
                            "HOME" (str (fs/path root "person"))
                            "USERPROFILE" (str (fs/path root "person"))
                            "DWA" (bin)
                            "GIT_CEILING_DIRECTORIES" (str root)}
                           (when at {"DWA_NOW" at})
                           (:env step))
                res (if-let [[from to] (:mv step)]
                      (do (fs/move (fs/path root from) (fs/path root to)) {:exit 0 :out "" :err ""})
                      (sh (fs/path root (or (:in step) "_")) env (or (:exec step) (into [(bin)] (:run step)))
                          (let [in (:stdin step)] (if (map? in) (json/generate-string in) in))))
                found (for [[k re] (:keep step)] [k (second (re-find (re-pattern re) (:out res)))])
                errs (into (into (check-step step res) (check-files root (:holds step))) (for [[k v] found :when (nil? v)] (str "nothing to keep as " k ": " (str/trim (:out res)))))]
            (recur more (inc i) at (into kept (filter second) found)
                   (into fails (map #(str group "/" name " step " i " (" (str/join " " (or (:exec step) (cons "dwa" (:run step)))) "): " %) errs))))))
      (finally (fs/delete-tree root {:force true})))))

(defn build []
  (let [r (sh "." {} ["cargo" "build" "-q"])]
    (print (:err r))
    (when-not (zero? (:exit r)) (System/exit 1))))

(defn -main [& _]
  (let [files (sort (map str (fs/glob "test/corpus" "**/cases.edn")))
        cases (for [f files
                    :let [data (edn/read-string (slurp f))
                          group (str (fs/file-name (fs/parent f)))]
                    c (:cases data)
                    ;; Windows runs no `#!` scripts (neither `:exec` nor stand-ins in `bin/`, such as `bin/agy`)
                    :when (not (and (fs/windows?)
                                    (or (some :exec (:steps c))
                                        (some (fn [s]
                                                (some (fn [[k v]]
                                                        (and (str/starts-with? k "bin/")
                                                             (str/starts-with? v "#!")))
                                                      (:files s)))
                                              (:steps c)))))]
                [f group c (:repos data)])
        ;; each case has its own folders, so they run side by side
        results (doall (pmap (fn [[f group c repos]] [(str group "/" (:name c)) (run-case f group c repos)]) cases))
        fails (mapcat second results)]
    (doseq [m fails] (println "FAIL" m))
    (println (str (count results) " cases, " (count (filter (comp seq second) results)) " failing"))
    (shutdown-agents)
    (System/exit (if (seq fails) 1 0))))
